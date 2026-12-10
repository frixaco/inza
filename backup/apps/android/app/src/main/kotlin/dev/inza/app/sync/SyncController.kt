package dev.inza.app.sync

import android.util.Log
import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.core.AppJson
import dev.inza.app.core.Core
import dev.inza.app.core.MediaSyncReport
import dev.inza.app.core.STORAGE_FULL
import dev.inza.app.core.toUserError
import dev.inza.app.core.userMessage
import dev.inza.ffi.AccountStoreInterface
import dev.inza.ffi.InzaException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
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
    data class Synced(val waiting: Int) : SyncOutcome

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
 * so a sync that waits on the network never blocks study. Only the worker
 * touches [syncStore] and the socket state.
 */
class SyncController(
    private val core: Core,
    private val account: Account,
    /** The database this controller syncs ([Account.databaseName]); it syncs only while its account is signed in. */
    private val database: String,
    private val signIn: SignIn,
    private val syncStore: Lazy<AccountStoreInterface>,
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

    /** The socket client: pings find a socket whose peer went away without a word. */
    private val liveHttp = http.newBuilder().pingInterval(PING_MS, TimeUnit.MILLISECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build()

    // The worker's schedule: only the worker reads and writes it.
    private var foreground = false

    /** When a sync was asked for ([NOT_DUE]: none). */
    private var due = NOT_DUE

    /** The next 5-minute poll, while in the foreground. */
    private var periodic = NOT_DUE

    /** The retry that the last sync set; a debounced change does not sync before it. */
    private var retryAt: Long? = null
    private var backoffStep = 0
    private val socket = LiveSocket()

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

    /** Waits for a trigger or the next due time, then syncs when one is due. */
    private suspend fun loop() {
        while (true) {
            val wake = minOf(due, periodic)
            val trigger = if (wake == NOT_DUE) {
                triggers.receive()
            } else {
                withTimeoutOrNull((wake - clock()).coerceAtLeast(0)) { triggers.receive() }
            }
            if (trigger != null) on(trigger, clock())
            val now = clock()
            if (minOf(due, periodic) > now) continue
            if (due > now && socket.isOpen) {
                // Only the poll is due, and the socket keeps the device up to date.
                periodic = now + PERIOD_MS
                continue
            }
            due = NOT_DUE
            if (foreground) periodic = now + PERIOD_MS
            after(syncOnce())
        }
    }

    /** What a trigger asks for. */
    private suspend fun on(trigger: Trigger, now: Long) {
        when (trigger) {
            Trigger.Now -> due = now
            // Debounce: 2 s after the last change, but never before a pending retry.
            Trigger.Changed -> due = maxOf(now + DEBOUNCE_MS, retryAt ?: 0)
            is Trigger.Foreground -> {
                foreground = trigger.on
                due = now
                periodic = if (foreground) now + PERIOD_MS else NOT_DUE
            }
            // The first request registers the socket; then the server pushes.
            is Trigger.LiveOpened -> if (socket.opened(trigger.socket)) due = now
            is Trigger.LivePush -> if (socket.owns(trigger.socket)) {
                Log.i(TAG, "live push: ${trigger.bytes.size} bytes")
                socket.failures = 0
                // A push that does not follow this device's cursor needs one POST (§8.5).
                if (!applyPush(trigger.bytes)) due = now
            }
            // A POST first, after the socket's backoff (none for a token that ran out); it opens the socket again.
            is Trigger.LiveClosed -> if (socket.closed(trigger.socket, trigger.code, now) && foreground) {
                due = minOf(due, maxOf(socket.notBefore, retryAt ?: 0))
            }
        }
    }

    /** What a sync's outcome asks for: a retry, the socket closed, or opened after its backoff. */
    private fun after(outcome: SyncOutcome?) {
        retryAt = (outcome as? SyncOutcome.WillRetry)?.atMs
        retryAt?.let { due = it }
        if (!foreground || outcome == null) {
            // The app is not open (its changes went just now), or signed out.
            socket.close()
        } else if (outcome is SyncOutcome.Synced && !socket.exists && socket.notBefore > clock()) {
            // The socket opens after its backoff, with one more POST.
            due = minOf(due, socket.notBefore)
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
        } catch (e: AnswerTooLarge) {
            // The issuer's token answer: the issuer was reached.
            SyncOutcome.Failed(e.userMessage())
        } catch (e: java.io.IOException) {
            retry("The server cannot be reached.")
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
        else -> overSocket(token) ?: exchange(transport(token), token)
    }

    private fun report(outcome: SyncOutcome) {
        Log.i(TAG, "sync: $outcome")
        val syncedAt = if (outcome is SyncOutcome.Synced) clock().also { account.setLastSyncedMs(database, it) } else null
        state.update { SyncStatus(running = false, lastSyncedMs = syncedAt ?: it.lastSyncedMs, outcome = outcome) }
    }

    private fun exchange(http: OkHttpTransport, token: String): SyncOutcome = try {
        val store = syncStore.value
        val summary = store.sync(http)
        core.remoteChanged()
        when {
            summary.blocked -> SyncOutcome.UpdateRequired(serverTooNew = true)
            summary.backoff -> retry("The server cannot take these changes yet.")
            else -> {
                if (summary.done && foreground && !socket.exists && clock() >= socket.notBefore) socket.connect(token)
                syncMedia(token)
                SyncOutcome.Synced(summary.unacked.toInt())
            }
        }
    } catch (e: InzaException) {
        // An answer over its limit came from the server: not offline.
        http.tooLarge?.let { return SyncOutcome.Failed(it) }
        when (http.lastFailedStatus) {
            401, 403 -> SyncOutcome.SignInExpired
            426 -> SyncOutcome.UpdateRequired(serverTooNew = false)
            429, 500, 502, 503, 504 -> retry("The server is busy.", http.lastRetryAfterMs)
            null -> {
                Log.i(TAG, "sync failed without an HTTP status: $e")
                if (http.unreachable) retry("The server cannot be reached.") else retry(localProblem(e))
            }
            else -> SyncOutcome.Failed(e.userMessage())
        }
    }

    /** Why a sync failed on this device rather than on the network: a database busy with a long write, or a full disk. */
    private fun localProblem(e: InzaException): String {
        val error = e.toUserError()
        val m = error.message.lowercase()
        return when {
            error.kind == STORAGE_FULL -> "This device is out of storage space."
            "locked" in m || "busy" in m -> "Waiting for this device to finish saving."
            else -> "Sync failed on this device: ${error.message}"
        }
    }

    private fun transport(token: String) = OkHttpTransport(account.serverUrl, token)

    /**
     * Uploads the blobs the server lacks, and on an unmetered network fetches
     * the media of cards due soon (§10). A failure waits for the next sync.
     */
    private fun syncMedia(token: String) {
        if (mediaPaused) return
        val http = transport(token)
        val download = if (unmetered()) "due_soon" else "none"
        val media = runCatching {
            AppJson.decodeFromString(MediaSyncReport.serializer(), syncStore.value.syncMedia(http, """{"download":"$download"}"""))
        }.also { mediaReplied(http) }.getOrNull() ?: return
        if (media.downloaded + media.uploaded > 0) core.remoteChanged()
    }

    /** No media request before this time: the server said to wait (429, §9.7). */
    @Volatile private var mediaPausedUntil = 0L

    private val mediaPaused: Boolean get() = clock() < mediaPausedUntil

    /**
     * A transport for one media request on demand (a card's image), or null
     * when signed out or inside a 429's `Retry-After`: the media routes take
     * the account rate, and each image of a card would send another request
     * the server refuses. Pass it to [mediaReplied] after the request.
     */
    suspend fun mediaTransport(): OkHttpTransport? = if (mediaPaused) null else signIn.accessToken()?.let(::transport)

    /** Notes the answer to a media request: after a 429, media waits for its `Retry-After`. */
    fun mediaReplied(http: OkHttpTransport) {
        if (http.lastFailedStatus != 429) return
        mediaPausedUntil = clock() + (http.lastRetryAfterMs ?: BASE_BACKOFF_MS).coerceAtMost(MAX_RETRY_AFTER_MS)
    }

    /**
     * Sync rounds as socket messages (§8.7), while the socket is open. Null
     * when the sync needs `POST /v1/sync`: the socket closed or did not
     * answer in time, the answer needs more than the socket can do, or
     * [MAX_LIVE_ROUNDS] rounds did not finish.
     */
    private suspend fun overSocket(token: String): SyncOutcome? {
        if (!socket.isOpen) return null
        val store = syncStore.value
        repeat(MAX_LIVE_ROUNDS) {
            val bytes = socket.request(store.liveRequest()) ?: return null
            val next = try {
                store.liveMessage(bytes)
            } catch (e: InzaException) {
                return null
            }
            socket.failures = 0
            when (next) {
                "done" -> {
                    core.remoteChanged()
                    syncMedia(token)
                    return SyncOutcome.Synced(0)
                }
                "again" -> core.remoteChanged()
                else -> return null
            }
        }
        return null
    }

    /** Applies a push from the server; false when it needs a POST, which also covers any failure here. */
    private suspend fun applyPush(bytes: ByteArray): Boolean = try {
        if (syncStore.value.liveMessage(bytes) != "done") {
            false
        } else {
            Log.i(TAG, "live push applied")
            core.remoteChanged()
            signIn.accessToken()?.let(::syncMedia)
            report(SyncOutcome.Synced((state.value.outcome as? SyncOutcome.Synced)?.waiting ?: 0))
            true
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Log.i(TAG, "live push not applied: $e")
        false
    }

    /**
     * The live socket (§8.7). The worker opens, uses, and drops it; OkHttp's
     * threads report its events as [Trigger]s and complete the request in
     * flight. A socket that is not [owns]ed any more (a closed one) is
     * ignored.
     */
    private inner class LiveSocket {
        @Volatile private var ws: WebSocket? = null

        /** A request on the socket that waits for its answer. */
        private inner class Pending(val ws: WebSocket, val reply: CompletableDeferred<ByteArray?>)

        @Volatile private var pending: Pending? = null

        /** The server accepted the socket. */
        var isOpen = false
            private set

        /** Socket failures in a row: the backoff before the next socket. */
        var failures = 0

        /** No new socket before this time. */
        var notBefore = 0L
            private set

        val exists: Boolean get() = ws != null

        fun owns(w: WebSocket) = w === ws

        fun connect(token: String) {
            val request = Request.Builder()
                .url(account.serverUrl + "/v1/sync/live")
                .header("Authorization", "Bearer $token")
                .build()
            ws = liveHttp.newWebSocket(request, object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    triggers.trySend(Trigger.LiveOpened(webSocket))
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    val b = bytes.toByteArray()
                    val p = pending
                    // The answer to the request in flight, or else a push for the worker.
                    if (p != null && p.ws === webSocket && isLiveReply(b) != false && p.reply.complete(b)) return
                    triggers.trySend(Trigger.LivePush(webSocket, b))
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                    lost(webSocket, code)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    lost(webSocket, response?.code ?: 0)
                }
            })
        }

        /** On the socket's thread. */
        private fun lost(webSocket: WebSocket, code: Int) {
            // At once: the worker may be in a long HTTP call before it reads the close.
            if (owns(webSocket)) liveState.value = false
            pending?.takeIf { it.ws === webSocket }?.reply?.complete(null)
            triggers.trySend(Trigger.LiveClosed(webSocket, code))
        }

        /** The server accepted [w]; false when it is not this socket. */
        fun opened(w: WebSocket): Boolean {
            if (!owns(w)) return false
            Log.i(TAG, "live socket open")
            isOpen = true
            liveState.value = true
            return true
        }

        /**
         * [w] closed; false when it is not this socket. A token that ran out
         * (4001) may open a new socket at once (§8.1), but only after a
         * socket that got a message: with tokens that expire at once, each
         * new socket closed with 4001 before any message, and the app
         * opened sockets with no wait. Else after a backoff.
         */
        fun closed(w: WebSocket, code: Int, now: Long): Boolean {
            if (!owns(w)) return false
            Log.i(TAG, "live socket closed: $code")
            drop()
            val step = failures++
            notBefore = if (code == CLOSE_TOKEN_EXPIRED && step == 0) now else now + backoff(step)
            return true
        }

        /**
         * Sends one request and waits for its answer; null without one in
         * [LIVE_REPLY_MS]. The socket may then be half-open: it is cancelled,
         * which reports [Trigger.LiveClosed] and backs off.
         */
        suspend fun request(bytes: ByteArray): ByteArray? {
            val w = ws?.takeIf { isOpen } ?: return null
            val reply = CompletableDeferred<ByteArray?>()
            pending = Pending(w, reply)
            val answer = try {
                if (w.send(bytes.toByteString())) withTimeoutOrNull(LIVE_REPLY_MS) { reply.await() } else null
            } finally {
                pending = null
            }
            if (answer == null) w.cancel()
            return answer
        }

        fun close() {
            ws?.close(1000, null)
            drop()
        }

        private fun drop() {
            ws = null
            isOpen = false
            liveState.value = false
        }
    }

    /** A retry after the server's `Retry-After` (at most an hour), else with full jitter. */
    private fun retry(message: String, afterMs: Long? = null): SyncOutcome.WillRetry =
        SyncOutcome.WillRetry(message, clock() + (afterMs?.coerceAtMost(MAX_RETRY_AFTER_MS) ?: backoff(backoffStep++)))

    /** Full jitter: a random wait up to 1 s · 2ⁿ, at most 5 minutes (§9.7). */
    private fun backoff(step: Int): Long {
        val cap = minOf(MAX_BACKOFF_MS, BASE_BACKOFF_MS shl step.coerceAtMost(20))
        return random.nextLong(cap + 1)
    }

    companion object {
        const val DEBOUNCE_MS = 2_000L
        private const val PERIOD_MS = 5 * 60_000L
        private const val BASE_BACKOFF_MS = 1_000L
        private const val MAX_BACKOFF_MS = 5 * 60_000L

        /** The longest wait a server's `Retry-After` gets: a huge one (a broken proxy) must not stop sync. */
        const val MAX_RETRY_AFTER_MS = 60 * 60_000L

        /** The worker's "no sync asked for" time. */
        private const val NOT_DUE = Long.MAX_VALUE

        /** A socket request without an answer in this time falls back to POST. */
        const val LIVE_REPLY_MS = 15_000L

        /** Socket rounds in a row that do not finish before a POST takes over. */
        private const val MAX_LIVE_ROUNDS = 3

        /** A ping every 15 s; no pong by the next one closes the socket. */
        const val PING_MS = 15_000L

        private const val TAG = "InzaSync"

        /** The server closes the socket with this code when the token runs out. */
        const val CLOSE_TOKEN_EXPIRED = 4001
    }
}
