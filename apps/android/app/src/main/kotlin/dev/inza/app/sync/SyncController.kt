package dev.inza.app.sync

import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.core.AppJson
import dev.inza.app.core.Core
import dev.inza.app.core.MediaSyncReport
import dev.inza.app.core.userMessage
import dev.inza.ffi.AccountStoreInterface
import dev.inza.ffi.InzaException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.random.Random

/** What the last sync did. */
sealed interface SyncOutcome {
    /** Up to date; [waiting] local changes the server has not confirmed yet. */
    data class Synced(val waiting: Int, val media: MediaSyncReport?) : SyncOutcome

    /** The server has changes that need a newer Inza (SYNC §9.6). Local changes are kept. */
    data object UpdateRequired : SyncOutcome

    /** The sign-in ran out and cannot be refreshed. */
    data object SignInExpired : SyncOutcome

    /** The server could not be reached, or asked to wait; Inza tries again by itself. */
    data class WillRetry(val message: String, val atMs: Long) : SyncOutcome

    data class Failed(val message: String) : SyncOutcome
}

data class SyncStatus(
    val running: Boolean = false,
    /** The end of the last sync that reached the server. */
    val lastSyncedMs: Long? = null,
    val outcome: SyncOutcome? = null,
)

/**
 * Syncs the account in the background (SYNC_DESIGN §8.7, §8.8): when the
 * app starts or returns to the foreground, when a network becomes
 * available, 2 seconds after the last local change, at once when the app
 * goes to the background, and every 5 minutes while it is open. Failures
 * back off with full jitter, from 1 second up to 5 minutes (§9.7).
 *
 * The worker has its own connection to the account database ([syncStore]),
 * so a sync that waits on the network never blocks study. On-demand media
 * downloads use a third connection ([mediaStore]), so a shown image does not
 * wait for a sync.
 *
 * There is no live socket: the core's UniFFI surface does not expose the
 * live channel messages (`/v1/sync/live`), only `sync`.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SyncController(
    private val core: Core,
    private val account: Account,
    private val signIn: SignIn,
    private val syncStore: Lazy<AccountStoreInterface>,
    private val mediaStore: Lazy<AccountStoreInterface>,
    private val unmetered: () -> Boolean,
    private val scope: CoroutineScope,
    private val clock: () -> Long = System::currentTimeMillis,
    private val worker: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1),
    private val random: Random = Random,
) {
    private sealed interface Trigger {
        data object Now : Trigger
        data object Changed : Trigger
        data class Foreground(val on: Boolean) : Trigger
    }

    private val triggers = Channel<Trigger>(Channel.UNLIMITED)
    private val state = MutableStateFlow(SyncStatus(lastSyncedMs = account.lastSyncedMs))
    val status: StateFlow<SyncStatus> = state.asStateFlow()

    private val fetches = Dispatchers.IO.limitedParallelism(1)
    private val inFlight = HashMap<String, Deferred<ByteArray?>>()

    fun start() {
        core.onLocalChange = { triggers.trySend(Trigger.Changed) }
        scope.launch(worker) { loop() }
    }

    /** Syncs as soon as possible (a button, sign-in, a network coming back). */
    fun syncNow() {
        triggers.trySend(Trigger.Now)
    }

    fun setForeground(on: Boolean) {
        triggers.trySend(Trigger.Foreground(on))
    }

    private suspend fun loop() {
        var foreground = false
        var due: Long? = null
        var periodic = Long.MAX_VALUE
        var retryAt: Long? = null
        while (true) {
            val wake = minOf(due ?: Long.MAX_VALUE, periodic)
            val trigger = if (wake == Long.MAX_VALUE) {
                triggers.receive()
            } else {
                withTimeoutOrNull((wake - clock()).coerceAtLeast(0)) { triggers.receive() }
            }
            val now = clock()
            when (trigger) {
                Trigger.Now -> due = now
                // Debounce: 2 s after the last change, but never before a pending retry.
                Trigger.Changed -> due = maxOf(now + DEBOUNCE_MS, retryAt ?: 0)
                is Trigger.Foreground -> {
                    foreground = trigger.on
                    due = now
                    periodic = if (foreground) now + PERIOD_MS else Long.MAX_VALUE
                }
                null -> {}
            }
            if (minOf(due ?: Long.MAX_VALUE, periodic) > clock()) continue
            due = null
            if (foreground) periodic = clock() + PERIOD_MS
            val outcome = syncOnce()
            retryAt = (outcome as? SyncOutcome.WillRetry)?.atMs
            if (retryAt != null) due = retryAt
        }
    }

    /** One sync with the server, or null when signed out. */
    private suspend fun syncOnce(): SyncOutcome? {
        if (account.session.value == null) return null
        state.update { it.copy(running = true) }
        val outcome = try {
            val token = signIn.accessToken()
            if (token == null) SyncOutcome.SignInExpired else exchange(OkHttpTransport(account.serverUrl, token))
        } catch (e: java.io.IOException) {
            retry("The server could not be reached.")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // Anything else is a bug; it must not end the worker (and with it every later sync).
            SyncOutcome.Failed(e.userMessage())
        }
        if (outcome !is SyncOutcome.WillRetry) backoffStep = 0
        val reached = outcome is SyncOutcome.Synced
        if (reached) account.lastSyncedMs = clock()
        state.update { SyncStatus(running = false, lastSyncedMs = if (reached) account.lastSyncedMs else it.lastSyncedMs, outcome = outcome) }
        return outcome
    }

    private fun exchange(http: OkHttpTransport): SyncOutcome = try {
        val store = syncStore.value
        val summary = store.sync(http)
        core.remoteChanged()
        when {
            summary.blocked -> SyncOutcome.UpdateRequired
            summary.backoff -> retry("The server cannot take these changes yet.")
            else -> {
                val download = if (unmetered()) "due_soon" else "none"
                val media = runCatching {
                    AppJson.decodeFromString(MediaSyncReport.serializer(), store.syncMedia(http, """{"download":"$download"}"""))
                }.getOrNull()
                if ((media?.downloaded ?: 0) + (media?.uploaded ?: 0) > 0) core.remoteChanged()
                SyncOutcome.Synced(summary.unacked.toInt(), media)
            }
        }
    } catch (e: InzaException) {
        when (http.lastFailedStatus) {
            401, 403 -> SyncOutcome.SignInExpired
            426 -> SyncOutcome.UpdateRequired
            429, 500, 502, 503, 504 -> retry("The server is busy.", http.lastRetryAfterMs)
            null -> retry("The server could not be reached.")
            else -> SyncOutcome.Failed(e.userMessage())
        }
    }

    private var backoffStep = 0

    /** A retry after the server's `Retry-After`, else with full jitter: a random wait up to 1 s · 2ⁿ, at most 5 minutes. */
    private fun retry(message: String, afterMs: Long? = null): SyncOutcome.WillRetry {
        val cap = minOf(MAX_BACKOFF_MS, BASE_BACKOFF_MS shl backoffStep.coerceAtMost(20))
        backoffStep++
        return SyncOutcome.WillRetry(message, clock() + (afterMs ?: random.nextLong(cap + 1)))
    }

    /**
     * One media blob for a shown card: this device's copy, or a checked
     * download. Null while the server has no copy, offline, or signed out.
     * Concurrent requests for one blob share one download, which runs in
     * the controller's scope: a caller that goes away (the card changed)
     * does not cancel it for the others.
     */
    suspend fun fetchMedia(sha256: String): ByteArray? {
        val download = synchronized(inFlight) {
            inFlight.getOrPut(sha256) {
                scope.async(fetches, start = CoroutineStart.LAZY) {
                    try {
                        val token = signIn.accessToken() ?: return@async null
                        runCatching { mediaStore.value.fetchMedia(OkHttpTransport(account.serverUrl, token), sha256) }.getOrNull()
                    } finally {
                        synchronized(inFlight) { inFlight.remove(sha256) }
                    }
                }
            }
        }
        download.start()
        return download.await()
    }

    private companion object {
        const val DEBOUNCE_MS = 2_000L
        const val PERIOD_MS = 5 * 60_000L
        const val BASE_BACKOFF_MS = 1_000L
        const val MAX_BACKOFF_MS = 5 * 60_000L
    }
}
