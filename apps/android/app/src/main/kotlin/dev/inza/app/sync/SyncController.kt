package dev.inza.app.sync

import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.core.AppJson
import dev.inza.app.core.Core
import dev.inza.app.core.MediaSyncReport
import dev.inza.app.core.userMessage
import dev.inza.ffi.AccountStoreInterface
import android.util.Log
import dev.inza.ffi.InzaException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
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
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.util.concurrent.TimeUnit
import kotlin.random.Random

/** What the last sync did. */
sealed interface SyncOutcome {
    /** Up to date; [waiting] local changes the server has not confirmed yet. */
    data class Synced(val waiting: Int, val media: MediaSyncReport?) : SyncOutcome

    /**
     * This version of Inza cannot sync: the server has changes it cannot
     * read ([serverTooNew]), or the server no longer accepts it (HTTP 426,
     * SYNC §9.6). Local changes are kept.
     */
    data class UpdateRequired(val serverTooNew: Boolean) : SyncOutcome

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
 * goes to the background, and every 5 minutes while it is open and has no
 * live socket. Failures back off with full jitter, from 1 second up to 5
 * minutes (§9.7).
 *
 * While the app is in the foreground, a sync that reaches the server's head
 * opens the live socket (`/v1/sync/live`). While it is open, every sync
 * round is a socket message, and the server's pushes apply at once. A round
 * that the socket cannot finish (no answer in [LIVE_REPLY_MS], a snapshot, a
 * new device ID) falls back to `POST /v1/sync`. A socket that closes opens
 * again after a successful POST, with backoff; a token that ran out (close
 * code 4001) opens it again at once. Pings find a half-open socket.
 *
 * The worker has its own connection to the account database ([syncStore]),
 * so a sync that waits on the network never blocks study. On-demand media
 * downloads use a third connection ([mediaStore]), so a shown image does not
 * wait for a sync. Only the worker touches [syncStore] and the socket state.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class SyncController(
    private val core: Core,
    private val account: Account,
    /** The database this controller syncs ([Account.databaseName]); it syncs only while its account is signed in. */
    private val database: String,
    private val signIn: SignIn,
    private val syncStore: Lazy<AccountStoreInterface>,
    private val mediaStore: Lazy<AccountStoreInterface>,
    private val unmetered: () -> Boolean,
    private val scope: CoroutineScope,
    private val clock: () -> Long = System::currentTimeMillis,
    private val worker: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1),
    private val random: Random = Random,
    http: OkHttpClient = SharedHttp,
) {
    private sealed interface Trigger {
        data object Now : Trigger
        data object Changed : Trigger
        data class Foreground(val on: Boolean) : Trigger
        class LiveOpened(val socket: WebSocket) : Trigger
        class LivePush(val socket: WebSocket, val bytes: ByteArray) : Trigger
        class LiveClosed(val socket: WebSocket, val code: Int) : Trigger
    }

    private val triggers = Channel<Trigger>(Channel.UNLIMITED)
    private val state = MutableStateFlow(SyncStatus(lastSyncedMs = account.lastSyncedMs(database)))
    val status: StateFlow<SyncStatus> = state.asStateFlow()

    private val liveState = MutableStateFlow(false)

    /** True while the live socket is open. */
    val live: StateFlow<Boolean> = liveState.asStateFlow()

    private val fetches = Dispatchers.IO.limitedParallelism(1)
    private val inFlight = HashMap<String, Deferred<ByteArray?>>()

    /** The socket client: pings find a socket whose peer went away without a word. */
    private val liveHttp = http.newBuilder().pingInterval(PING_MS, TimeUnit.MILLISECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build()

    // Worker state.
    private var foreground = false
    @Volatile private var socket: WebSocket? = null
    private var socketOpen = false
    private var liveFailures = 0
    private var liveNotBefore = 0L
    private var backoffStep = 0

    /** A request on the socket that waits for its answer. Set by the worker, completed by the socket's thread. */
    private class Pending(val socket: WebSocket, val reply: CompletableDeferred<ByteArray?>)

    @Volatile private var pending: Pending? = null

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
                is Trigger.LiveOpened -> if (trigger.socket === socket) {
                    Log.i(TAG, "live socket open")
                    socketOpen = true
                    liveState.value = true
                    // The first request registers the socket; then the server pushes.
                    due = now
                }
                is Trigger.LivePush -> if (trigger.socket === socket) {
                    Log.i(TAG, "live push: ${trigger.bytes.size} bytes")
                    liveFailures = 0
                    // A push that does not follow this device's cursor needs one POST (§8.5).
                    if (!applyPush(trigger.bytes)) due = now
                }
                is Trigger.LiveClosed -> if (trigger.socket === socket) {
                    Log.i(TAG, "live socket closed: ${trigger.code}")
                    dropSocket()
                    // 4001: the token ran out; a new one opens the socket at once (§8.1).
                    // Else a POST first, with backoff; it opens the socket again when it succeeds.
                    liveNotBefore = if (trigger.code == CLOSE_TOKEN_EXPIRED) now else now + backoff(liveFailures++)
                    if (foreground) due = minOf(due ?: Long.MAX_VALUE, maxOf(liveNotBefore, retryAt ?: 0))
                }
                null -> {}
            }
            val at = clock()
            if (periodic <= at && socketOpen && (due ?: Long.MAX_VALUE) > at) {
                // The socket keeps the device up to date: no poll.
                periodic = at + PERIOD_MS
                continue
            }
            if (minOf(due ?: Long.MAX_VALUE, periodic) > at) continue
            due = null
            if (foreground) periodic = clock() + PERIOD_MS
            val outcome = syncOnce()
            retryAt = (outcome as? SyncOutcome.WillRetry)?.atMs
            if (retryAt != null) due = retryAt
            if (!foreground || outcome == null) {
                // The app is not open (its changes went just now), or signed out.
                closeSocket()
            } else if (outcome is SyncOutcome.Synced && socket == null && liveNotBefore > clock()) {
                // The socket opens after its backoff, with one more POST.
                due = minOf(due ?: Long.MAX_VALUE, liveNotBefore)
            }
        }
    }

    /** One sync with the server, or null when signed out or signed in to another account than this database's. */
    private suspend fun syncOnce(): SyncOutcome? {
        if (account.session.value == null || account.databaseName() != database) return null
        state.update { it.copy(running = true) }
        val outcome = try {
            val first = attempt(signIn.accessToken())
            // A token the server refuses: renew it once and try again.
            if (first == SyncOutcome.SignInExpired) attempt(signIn.accessToken(renew = true)) else first
        } catch (e: java.io.IOException) {
            retry("The server could not be reached.")
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // Anything else is a bug; it must not end the worker (and with it every later sync).
            SyncOutcome.Failed(e.userMessage())
        }
        if (outcome !is SyncOutcome.WillRetry) backoffStep = 0
        report(outcome)
        return outcome
    }

    private suspend fun attempt(token: String?): SyncOutcome = when (token) {
        null -> SyncOutcome.SignInExpired
        else -> overSocket(token) ?: exchange(OkHttpTransport(account.serverUrl, token), token)
    }

    private fun report(outcome: SyncOutcome) {
        Log.i(TAG, "sync: $outcome")
        val reached = outcome is SyncOutcome.Synced
        if (reached) account.setLastSyncedMs(database, clock())
        state.update { SyncStatus(running = false, lastSyncedMs = if (reached) account.lastSyncedMs(database) else it.lastSyncedMs, outcome = outcome) }
    }

    private fun exchange(http: OkHttpTransport, token: String): SyncOutcome = try {
        val store = syncStore.value
        val summary = store.sync(http)
        core.remoteChanged()
        when {
            summary.blocked -> SyncOutcome.UpdateRequired(serverTooNew = true)
            summary.backoff -> retry("The server cannot take these changes yet.")
            else -> {
                if (summary.done && foreground && socket == null && clock() >= liveNotBefore) openSocket(token)
                SyncOutcome.Synced(summary.unacked.toInt(), media(http))
            }
        }
    } catch (e: InzaException) {
        when (http.lastFailedStatus) {
            401, 403 -> SyncOutcome.SignInExpired
            426 -> SyncOutcome.UpdateRequired(serverTooNew = false)
            429, 500, 502, 503, 504 -> retry("The server is busy.", http.lastRetryAfterMs)
            null -> {
                Log.i(TAG, "sync failed without an HTTP status: $e")
                if (http.unreachable) retry("The server could not be reached.") else retry(localProblem(e))
            }
            else -> SyncOutcome.Failed(e.userMessage())
        }
    }

    /** Why a sync failed on this device rather than on the network: a database busy with a long write, or a full disk. */
    private fun localProblem(e: InzaException): String {
        val message = e.userMessage()
        val m = message.lowercase()
        return when {
            "full" in m -> "This device is out of storage space."
            "locked" in m || "busy" in m -> "Waiting for this device to finish saving."
            else -> "Sync failed on this device: $message"
        }
    }

    /** Uploads the blobs the server lacks, and on an unmetered network fetches the media of cards due soon (§10). */
    private fun media(http: OkHttpTransport): MediaSyncReport? {
        val download = if (unmetered()) "due_soon" else "none"
        val media = runCatching {
            AppJson.decodeFromString(MediaSyncReport.serializer(), syncStore.value.syncMedia(http, """{"download":"$download"}"""))
        }.getOrNull()
        if ((media?.downloaded ?: 0) + (media?.uploaded ?: 0) > 0) core.remoteChanged()
        return media
    }

    /**
     * Sync rounds as socket messages (§8.7), while the socket is open. Null
     * when the sync needs `POST /v1/sync`: the socket closed or did not
     * answer in time, the answer needs more than the socket can do, or
     * [MAX_LIVE_ROUNDS] rounds did not finish.
     */
    private suspend fun overSocket(token: String): SyncOutcome? {
        val ws = socket?.takeIf { socketOpen } ?: return null
        val store = syncStore.value
        repeat(MAX_LIVE_ROUNDS) {
            val reply = CompletableDeferred<ByteArray?>()
            pending = Pending(ws, reply)
            val bytes = try {
                if (!ws.send(store.liveRequest().toByteString())) null else withTimeoutOrNull(LIVE_REPLY_MS) { reply.await() }
            } finally {
                pending = null
            }
            if (bytes == null) {
                // No answer: the socket may be half-open. Closing it reports LiveClosed, which backs off.
                ws.cancel()
                return null
            }
            val next = try {
                store.liveMessage(bytes)
            } catch (e: InzaException) {
                return null
            }
            liveFailures = 0
            when (next) {
                "done" -> {
                    core.remoteChanged()
                    return SyncOutcome.Synced(0, media(OkHttpTransport(account.serverUrl, token)))
                }
                "again" -> core.remoteChanged()
                else -> return null
            }
        }
        return null
    }

    /** Applies a push from the server; false when it needs a POST. */
    private suspend fun applyPush(bytes: ByteArray): Boolean {
        val next = try {
            syncStore.value.liveMessage(bytes)
        } catch (e: InzaException) {
            return false
        }
        if (next != "done") return false
        Log.i(TAG, "live push applied")
        core.remoteChanged()
        val media = try {
            signIn.accessToken()?.let { media(OkHttpTransport(account.serverUrl, it)) }
        } catch (e: java.io.IOException) {
            null
        }
        val waiting = (state.value.outcome as? SyncOutcome.Synced)?.waiting ?: 0
        report(SyncOutcome.Synced(waiting, media))
        return true
    }

    private fun openSocket(token: String) {
        val request = Request.Builder()
            .url(account.serverUrl + "/v1/sync/live")
            .header("Authorization", "Bearer $token")
            .build()
        socket = liveHttp.newWebSocket(request, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                triggers.trySend(Trigger.LiveOpened(webSocket))
            }

            override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                val b = bytes.toByteArray()
                val p = pending
                // The answer to the request in flight, or else a push for the worker.
                if (p != null && p.socket === webSocket && isLiveReply(b) != false && p.reply.complete(b)) return
                triggers.trySend(Trigger.LivePush(webSocket, b))
            }

            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                webSocket.close(1000, null)
                closed(webSocket, code)
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                closed(webSocket, response?.code ?: 0)
            }
        })
    }

    /** Called from the socket's thread. */
    private fun closed(webSocket: WebSocket, code: Int) {
        // At once: the worker may be in a long HTTP call before it reads the close.
        if (webSocket === socket) liveState.value = false
        pending?.takeIf { it.socket === webSocket }?.reply?.complete(null)
        triggers.trySend(Trigger.LiveClosed(webSocket, code))
    }

    private fun closeSocket() {
        socket?.close(1000, null)
        dropSocket()
    }

    private fun dropSocket() {
        socket = null
        socketOpen = false
        liveState.value = false
    }

    /** A retry after the server's `Retry-After`, else with full jitter. */
    private fun retry(message: String, afterMs: Long? = null): SyncOutcome.WillRetry =
        SyncOutcome.WillRetry(message, clock() + (afterMs ?: backoff(backoffStep++)))

    /** Full jitter: a random wait up to 1 s · 2ⁿ, at most 5 minutes (§9.7). */
    private fun backoff(step: Int): Long {
        val cap = minOf(MAX_BACKOFF_MS, BASE_BACKOFF_MS shl step.coerceAtMost(20))
        return random.nextLong(cap + 1)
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

    companion object {
        const val DEBOUNCE_MS = 2_000L
        const val PERIOD_MS = 5 * 60_000L
        const val BASE_BACKOFF_MS = 1_000L
        const val MAX_BACKOFF_MS = 5 * 60_000L

        /** A socket request without an answer in this time falls back to POST. */
        const val LIVE_REPLY_MS = 15_000L

        /** Socket rounds in a row that do not finish before a POST takes over. */
        const val MAX_LIVE_ROUNDS = 3

        /** A ping every 15 s; no pong by the next one closes the socket. */
        const val PING_MS = 15_000L

        private const val TAG = "InzaSync"

        /** The server closes the socket with this code when the token runs out. */
        const val CLOSE_TOKEN_EXPIRED = 4001
    }
}
