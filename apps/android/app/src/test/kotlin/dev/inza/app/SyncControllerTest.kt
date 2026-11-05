package dev.inza.app

import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.account.Tokens
import dev.inza.app.core.Core
import dev.inza.app.sync.SyncController
import dev.inza.app.sync.OkHttpTransport
import dev.inza.app.sync.SyncOutcome
import dev.inza.app.sync.isLiveReply
import dev.inza.ffi.AccountStore
import dev.inza.ffi.AccountStoreInterface
import dev.inza.ffi.HttpTransport
import dev.inza.ffi.InzaException
import dev.inza.ffi.SyncSummary
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import okhttp3.OkHttpClient
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.lang.reflect.Proxy
import java.nio.file.Files
import kotlin.random.Random

/**
 * The sync triggers, debounce, period, and backoff of [SyncController]
 * (SYNC_DESIGN §8.7, §8.8, §9.7) on virtual time. The store's `sync` is a
 * fake that records when it runs, except where the real core meets a real
 * HTTP reply.
 */
@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SyncControllerTest {
    private val server = MockWebServer().apply { start() }
    private val dir: File = Files.createTempDirectory("inza-sync").toFile()

    /** Virtual time of each `sync` call, relative to the start of the test. */
    private val syncs = mutableListOf<Long>()

    @After
    fun close() {
        server.shutdown()
        dir.deleteRecursively()
    }

    private val ok = SyncSummary(rounds = 1u, done = true, backoff = false, blocked = false, snapshots = 0u, repairs = 0u, unacked = 0u)

    /** No other store call is expected. */
    private val unused = Proxy.newProxyInstance(javaClass.classLoader, arrayOf(AccountStoreInterface::class.java)) { _, method, _ ->
        error("unexpected call ${method.name}")
    } as AccountStoreInterface

    /** Live messages the store applied, in order. */
    private val applied = mutableListOf<List<Byte>>()

    private fun TestScope.fakeStore(onLive: (ByteArray) -> String = { "done" }, onSync: (HttpTransport) -> SyncSummary): AccountStoreInterface =
        object : AccountStoreInterface by unused {
            override fun sync(http: HttpTransport): SyncSummary {
                syncs += testScheduler.currentTime
                return onSync(http)
            }

            override fun syncMedia(http: HttpTransport, optionsJson: String) = """{"uploaded":0,"downloaded":0}"""

            override fun liveRequest() = REQUEST

            override fun liveMessage(bytes: ByteArray): String {
                applied += bytes.toList()
                return onLive(bytes)
            }
        }

    /** Runs the worker until [done] holds; socket events arrive on OkHttp's threads in real time. */
    private fun TestScope.until(what: String, done: () -> Boolean) {
        val end = System.nanoTime() + 10_000_000_000
        while (true) {
            runCurrent()
            if (done()) return
            check(System.nanoTime() < end) { "timed out: $what" }
            Thread.sleep(5)
        }
    }

    /** A live socket on the mock server: answers each request with [REPLY] unless [answer] is false. */
    private inner class ServerSocket(val answer: Boolean = true, val closeWith: Int? = null, val closeOnOpen: Int? = null) : WebSocketListener() {
        @Volatile var socket: WebSocket? = null
        val requests = java.util.concurrent.atomic.AtomicInteger()
        @Volatile var closed = false

        override fun onOpen(webSocket: WebSocket, response: okhttp3.Response) {
            socket = webSocket
            closeOnOpen?.let { webSocket.close(it, "token expired") }
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            requests.incrementAndGet()
            if (answer) webSocket.send(REPLY.toByteString())
            closeWith?.let { webSocket.close(it, "token expired") }
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(code, null)
            closed = true
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: okhttp3.Response?) {
            closed = true
        }
    }

    private fun upgrade(listener: ServerSocket) = server.enqueue(MockResponse().withWebSocketUpgrade(listener))

    private fun TestScope.controller(
        store: AccountStoreInterface,
        account: Account = signedInAccount(server.url("/").toString()),
        random: Random = Random,
        database: String? = null,
    ): Pair<SyncController, Core> {
        val core = Core(store, StandardTestDispatcher(testScheduler))
        val sync = SyncController(
            core = core,
            account = account,
            database = database ?: account.databaseName(),
            signIn = SignIn(account, OkHttpClient(), ""),
            syncStore = lazyOf(store),
            unmetered = { false },
            scope = backgroundScope,
            clock = { EPOCH + testScheduler.currentTime },
            worker = StandardTestDispatcher(testScheduler),
            random = random,
        )
        sync.start()
        runCurrent()
        return sync to core
    }

    /** One server request that fails as the real core's request would, through the app's transport. */
    private fun failingRequest(http: HttpTransport): Nothing {
        val reply = http.request("POST", "/v1/sync", "application/vnd.inza.sync+cbor", null, ByteArray(0))
        throw InzaException.Failed("network", "HTTP ${reply.status}", "{}")
    }

    @Test
    fun aLocalChangeSyncsTwoSecondsAfterTheLastChange() = runTest {
        val (_, core) = controller(fakeStore { ok })
        core.onLocalChange()
        advanceTimeBy(1_500)
        core.onLocalChange()
        advanceTimeBy(1_999)
        runCurrent()
        assertEquals("the debounce restarts with each change", emptyList<Long>(), syncs)
        advanceTimeBy(1)
        runCurrent()
        assertEquals(listOf(3_500L), syncs)
        advanceTimeBy(60_000)
        assertEquals("one sync for the burst, none while in the background", 1, syncs.size)
    }

    @Test
    fun theForegroundSyncsAtOnceThenEveryFiveMinutes() = runTest {
        val (sync, _) = controller(fakeStore { ok })
        sync.setForeground(true)
        runCurrent()
        assertEquals(listOf(0L), syncs)
        advanceTimeBy(FIVE_MIN - 1)
        runCurrent()
        assertEquals(1, syncs.size)
        advanceTimeBy(1)
        runCurrent()
        advanceTimeBy(FIVE_MIN)
        runCurrent()
        assertEquals(listOf(0L, FIVE_MIN, 2 * FIVE_MIN), syncs)

        // Going to the background sends at once, then the timer stops.
        advanceTimeBy(1_000)
        sync.setForeground(false)
        runCurrent()
        advanceTimeBy(30 * 60_000)
        assertEquals(listOf(0L, FIVE_MIN, 2 * FIVE_MIN, 2 * FIVE_MIN + 1_000), syncs)
    }

    @Test
    fun anUnreachableServerBacksOffWithFullJitterUpToFiveMinutes() = runTest {
        // Draws half of each bound and records the bounds asked for.
        val bounds = mutableListOf<Long>()
        val half = object : Random() {
            override fun nextBits(bitCount: Int) = error("not used")
            override fun nextLong(until: Long): Long {
                bounds += until
                return until / 2
            }
        }
        var reachable = false
        val account = signedInAccount("http://127.0.0.1:1")
        val (sync, core) = controller(fakeStore { if (reachable) ok else failingRequest(it) }, account, half)
        sync.syncNow()
        runCurrent()
        advanceTimeBy(20 * FIVE_MIN)
        runCurrent()

        // Bounds 1 s · 2ⁿ (inclusive), at most 5 minutes; each wait is the drawn value.
        val caps = listOf(1_000L, 2_000, 4_000, 8_000, 16_000, 32_000, 64_000, 128_000, 256_000, 300_000, 300_000)
        assertEquals(caps.map { it + 1 }, bounds.take(caps.size))
        val waits = syncs.zipWithNext { a, b -> b - a }
        assertEquals(bounds.map { it / 2 }.take(waits.size), waits)
        val outcome = sync.status.value.outcome
        assertTrue("$outcome", outcome is SyncOutcome.WillRetry && outcome.message == "The server cannot be reached.")
        assertNull("an unreachable server is not a sync", sync.status.value.lastSyncedMs)

        // A success resets the backoff: the next failure waits at most 1 s again.
        reachable = true
        sync.syncNow()
        runCurrent()
        assertTrue(sync.status.value.outcome is SyncOutcome.Synced)
        assertEquals(EPOCH + testScheduler.currentTime, sync.status.value.lastSyncedMs)
        reachable = false
        bounds.clear()
        core.onLocalChange()
        advanceTimeBy(2_000)
        runCurrent()
        assertEquals(1_001L, bounds.first())
    }

    @Test
    fun retryAfterFromTheRealCoreIsKeptEvenWhenTheLearnerKeepsEditing() = runTest {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", "30"))
        server.enqueue(MockResponse().setResponseCode(503).setHeader("Retry-After", "10"))
        val store = fakeStore { real.sync(it) }
        val (sync, core) = controller(store)
        sync.syncNow()
        runCurrent()
        val outcome = sync.status.value.outcome
        assertTrue("$outcome", outcome is SyncOutcome.WillRetry && outcome.atMs == EPOCH + 30_000)

        // A change does not move the sync before the server's time.
        advanceTimeBy(1_000)
        core.onLocalChange()
        advanceTimeBy(28_999)
        runCurrent()
        assertEquals(listOf(0L), syncs)
        advanceTimeBy(1)
        runCurrent()
        assertEquals(listOf(0L, 30_000L), syncs)
        assertEquals(EPOCH + 40_000, (sync.status.value.outcome as SyncOutcome.WillRetry).atMs)
    }

    /**
     * A server or proxy sends any Retry-After it likes. Only whole seconds
     * count (RFC 9110 §10.2.3), and a huge number saturates: "-1" and a
     * value past Long overflowed to a wait in the past, so the worker
     * retried at once, again and again.
     */
    @Test
    fun aRetryAfterOfAnySizeNeitherSpinsNorStopsSync() = runTest {
        val cases = listOf(
            "2" to 2_000L, "0" to 0L, " 7 " to 7_000L, "9223372036854775" to 9_223_372_036_854_775_000L,
            "9223372036854776" to Long.MAX_VALUE, "99999999999999999999" to Long.MAX_VALUE,
            "-1" to null, "1.5" to null, "1e3" to null, "Wed, 21 Oct 2015 07:28:00 GMT" to null,
        )
        for ((header, expected) in cases) {
            server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", header))
            val http = dev.inza.app.sync.OkHttpTransport(server.url("/").toString().trimEnd('/'), "t")
            val reply = http.request("POST", "/v1/sync", null, null, ByteArray(0))
            assertEquals(header, 429, reply.status.toInt())
            assertEquals(header, expected, http.lastRetryAfterMs)
            assertEquals(header, expected?.toULong(), reply.retryAfterMs)
        }

        // The worker waits at most an hour for a huge one, and backs off for one it cannot read.
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", "9223372036854775807"))
        server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", "-1"))
        val most = object : Random() {
            override fun nextBits(bitCount: Int) = error("not used")
            override fun nextLong(until: Long) = until - 1
        }
        val (sync, _) = controller(fakeStore { real.sync(it) }, random = most)
        sync.syncNow()
        runCurrent()
        assertEquals(EPOCH + SyncController.MAX_RETRY_AFTER_MS, (sync.status.value.outcome as SyncOutcome.WillRetry).atMs)
        sync.syncNow()
        runCurrent()
        val now = EPOCH + testScheduler.currentTime
        assertEquals("a full backoff step, not at once", now + 1_000, (sync.status.value.outcome as SyncOutcome.WillRetry).atMs)
        assertEquals(2, syncs.size)
    }

    /**
     * The media routes take the account rate (429 with Retry-After). A card
     * fetches each image that is not on this device; after a 429 no media
     * request goes out until Retry-After is over, else every image of every
     * card sent another request the server refused.
     */
    @Test
    fun mediaWaitsForTheRetryAfterOfA429() = runTest {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        val (sync, _) = controller(fakeStore { ok })
        server.enqueue(MockResponse().setResponseCode(429).setHeader("Retry-After", "30"))
        suspend fun fetch(sha: String): ByteArray? {
            val http = sync.mediaTransport() ?: return null
            return try {
                runCatching { real.fetchMedia(http, sha) }.getOrNull()
            } finally {
                sync.mediaReplied(http)
            }
        }
        assertNull(fetch("a".repeat(64)))
        assertEquals(1, server.requestCount)
        assertNull(fetch("b".repeat(64)))
        assertEquals("no request inside Retry-After", 1, server.requestCount)

        advanceTimeBy(30_000)
        server.enqueue(MockResponse().setResponseCode(404))
        fetch("b".repeat(64))
        assertTrue("asks again after it", server.requestCount > 1)
    }

    /**
     * A hostile or broken server could send an endless answer, and the app
     * read it whole into memory. A sync or API answer is now read up to
     * 16 MiB (SYNC §8.6) and a media file up to 100 MiB (§10): the read
     * stops near the limit, and a larger declared length stops it before
     * the body.
     */
    @Test
    fun eachAnswerIsReadUpToItsLimit() {
        val server = 16L shl 20
        val media = 100L shl 20
        val slack = 8L shl 20
        fun post(s: StreamingServer) = OkHttpTransport(s.url, "t").request("POST", "/v1/sync", null, null, ByteArray(0))

        StreamingServer(2 * server).use { s ->
            val reply = post(s)
            assertEquals(200, reply.status.toInt())
            assertEquals("The server sent an answer larger than 16 MiB. Inza stopped reading it.", reply.error)
            val sent = s.sent()
            assertTrue("${sent shr 20} MiB sent", sent < server + slack)
        }
        StreamingServer(server + 1, declare = server + 1).use { s ->
            assertEquals("The server sent an answer larger than 16 MiB. Inza stopped reading it.", post(s).error)
            assertTrue("declared: the body is not read", s.sent() < slack)
        }
        StreamingServer(server, declare = server).use { s ->
            val reply = post(s)
            assertNull("the limit itself is allowed", reply.error)
            assertEquals(server, reply.body.size.toLong())
        }
        StreamingServer(2 * media).use { s ->
            val reply = OkHttpTransport("http://unused", "t").request("GET", s.url + "/blob", null, null, ByteArray(0))
            assertEquals("The media store sent an answer larger than 100 MiB. Inza stopped reading it.", reply.error)
            val sent = s.sent()
            assertTrue("${sent shr 20} MiB sent", sent < media + slack)
        }
    }

    /** A sync whose answer is over 16 MiB fails with the sentence; the server was reached, so it is not "offline". */
    @Test
    fun aSyncAnswerOver16MiBFailsWithTheSentence() = runTest {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        StreamingServer(32L shl 20).use { s ->
            val (sync, _) = controller(fakeStore { real.sync(it) }, signedInAccount(s.url))
            sync.syncNow()
            runCurrent()
            assertEquals(SyncOutcome.Failed("The server sent an answer larger than 16 MiB. Inza stopped reading it."), sync.status.value.outcome)
            assertEquals(
                "Sync failed: The server sent an answer larger than 16 MiB. Inza stopped reading it.",
                dev.inza.app.ui.syncLine(sync.status.value, signedIn = true, nowMs = EPOCH)!!.text,
            )
        }
    }

    @Test
    fun aRefusedTokenOrAnOldAppStopsRetrying() = runTest {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        server.enqueue(MockResponse().setResponseCode(401))
        server.enqueue(MockResponse().setResponseCode(426))
        val (sync, _) = controller(fakeStore { real.sync(it) })
        sync.syncNow()
        runCurrent()
        assertEquals(SyncOutcome.SignInExpired, sync.status.value.outcome)
        advanceTimeBy(30 * 60_000)
        assertEquals("no retry without the learner", 1, syncs.size)

        sync.syncNow()
        runCurrent()
        assertEquals(SyncOutcome.UpdateRequired(serverTooNew = false), sync.status.value.outcome)
        val line = dev.inza.app.ui.syncLine(sync.status.value, signedIn = true, nowMs = EPOCH)!!.text
        assertTrue("426 is this version, not the server's changes: $line", line.contains("no longer accepts this version"))
        advanceTimeBy(30 * 60_000)
        assertEquals(2, syncs.size)
    }

    @Test
    fun aRefusedTokenIsRenewedOnceAndTheSyncRunsWithTheNewOne() = runTest {
        val account = signedInAccount(server.url("/").toString())
        account.storeTokens(Tokens("old", refreshToken = "refresh"), account = "tester", tokenEndpoint = server.url("/token").toString())
        server.enqueue(MockResponse().setResponseCode(401))
        server.enqueue(MockResponse().setBody("""{"access_token":"new","expires_in":3600,"refresh_token":"refresh-2"}"""))
        server.enqueue(MockResponse().setResponseCode(200))
        val store = fakeStore { http ->
            val reply = http.request("POST", "/v1/sync", "application/vnd.inza.sync+cbor", null, ByteArray(0))
            if (reply.status.toInt() != 200) throw InzaException.Failed("sync", "HTTP ${reply.status}", "{}")
            ok
        }
        val (sync, _) = controller(store, account)
        sync.syncNow()
        until("synced") { sync.status.value.outcome is SyncOutcome.Synced }
        assertEquals("Bearer old", server.takeRequest().getHeader("Authorization"))
        assertEquals("/token", server.takeRequest().path)
        assertEquals("Bearer new", server.takeRequest().getHeader("Authorization"))
    }

    @Test
    fun eachAccountHasItsOwnDatabaseAndNeverSyncsAnothers() = runTest {
        val account = signedInAccount(server.url("/").toString())
        val first = account.databaseName()
        // The database of another account, open while this one is signed in: no sync.
        val (sync, core) = controller(fakeStore { ok }, account, database = "account-other.sqlite")
        sync.setForeground(true)
        sync.syncNow()
        core.onLocalChange()
        advanceTimeBy(20 * FIVE_MIN)
        assertEquals(emptyList<Long>(), syncs)

        account.storeTokens(Tokens("t2"), account = "second", tokenEndpoint = null)
        val second = account.databaseName()
        assertTrue("$first, $second", first != second)
        account.signOut()
        assertEquals("signed out: the one used last", second, account.databaseName())
        account.storeTokens(Tokens("t3"), account = "tester", tokenEndpoint = null)
        assertEquals("the first account keeps its database", first, account.databaseName())
        account.storeTokens(Tokens("t4"), account = "second", tokenEndpoint = null)
        assertEquals(second, account.databaseName())
    }

    @Test
    fun signedOutNeverSyncs() = runTest {
        val account = signedInAccount(server.url("/").toString()).apply { signOut() }
        val (sync, core) = controller(fakeStore { ok }, account)
        sync.setForeground(true)
        sync.syncNow()
        core.onLocalChange()
        advanceTimeBy(20 * FIVE_MIN)
        assertEquals(emptyList<Long>(), syncs)
        assertNull(sync.status.value.outcome)
    }

    @Test
    fun theLiveSocketCarriesSyncsAndPushesWhileTheAppIsOpen() = runTest {
        val first = ServerSocket()
        upgrade(first)
        val (sync, core) = controller(fakeStore { ok })
        sync.setForeground(true)
        // One POST reaches the head, then the socket opens and its first request registers it.
        until("socket registered") { first.requests.get() == 1 && applied.size == 1 }
        assertEquals(listOf(0L), syncs)
        assertTrue(sync.live.value)
        assertEquals(REPLY.toList(), applied[0])
        assertEquals("GET /v1/sync/live HTTP/1.1", server.takeRequest().requestLine)

        // A push applies at once, with no POST.
        val revision = core.changes.value
        first.socket!!.send(PUSH.toByteString())
        until("push applied") { applied.size == 2 }
        assertEquals(PUSH.toList(), applied[1])
        assertTrue(core.changes.value > revision)

        // A local change goes as a socket message; no poll while the socket is open.
        core.onLocalChange()
        advanceTimeBy(2_000)
        until("change sent") { first.requests.get() == 2 && applied.size == 3 }
        advanceTimeBy(3 * FIVE_MIN)
        runCurrent()
        assertEquals(listOf(0L), syncs)
        assertTrue(sync.status.value.outcome is SyncOutcome.Synced)

        // The background sends at once, over the socket, then closes it.
        sync.setForeground(false)
        until("socket closed") { first.closed && !sync.live.value }
        assertEquals(3, first.requests.get())
        assertEquals(listOf(0L), syncs)
    }

    @Test
    fun aPushThatDoesNotFollowTheCursorRunsOneSyncRound() = runTest {
        val first = ServerSocket()
        upgrade(first)
        val (sync, _) = controller(fakeStore(onLive = { if (it.contentEquals(PUSH)) "again" else "done" }) { ok })
        sync.setForeground(true)
        until("socket registered") { applied.size == 1 }
        first.socket!!.send(PUSH.toByteString())
        // The round goes over the open socket (§8.5: one sync request, the same body as the POST).
        until("one more round") { first.requests.get() == 2 && applied.size == 3 }
        assertEquals(listOf(0L), syncs)
        assertTrue(sync.live.value)
    }

    @Test
    fun aSocketThatStopsAnsweringFallsBackToPostThenOpensAgainWithBackoff() = runTest {
        // Draws the whole bound, so the wait is known.
        val most = object : Random() {
            override fun nextBits(bitCount: Int) = error("not used")
            override fun nextLong(until: Long) = until - 1
        }
        val first = ServerSocket(answer = false)
        upgrade(first)
        val second = ServerSocket()
        upgrade(second)
        val (sync, core) = controller(fakeStore { ok }, random = most)
        sync.setForeground(true)
        until("first request sent") { first.requests.get() == 1 }
        // Half-open: the request gets no answer.
        advanceTimeBy(SyncController.LIVE_REPLY_MS)
        until("POST after the silent socket") { syncs.size == 2 }
        assertEquals(SyncController.LIVE_REPLY_MS, syncs[1])
        until("socket given up") { first.closed && !sync.live.value }
        assertTrue(sync.status.value.outcome is SyncOutcome.Synced)

        // The socket opens again after its backoff (up to 1 s), after one more POST.
        val closedAt = testScheduler.currentTime
        advanceTimeBy(999)
        runCurrent()
        assertEquals(2, syncs.size)
        advanceTimeBy(1)
        // Waits for the answer too: a change seen during the round would start its debounce later.
        until("second socket registered") { second.requests.get() == 1 && sync.live.value && !sync.status.value.running }
        assertEquals(listOf(0L, SyncController.LIVE_REPLY_MS, closedAt + 1_000), syncs)

        core.onLocalChange()
        advanceTimeBy(2_000)
        until("change over the new socket") { second.requests.get() == 2 }
        assertEquals(3, syncs.size)
    }

    @Test
    fun aSocketThatClosesWhileTheWorkerIsBusyIsNotLiveAtOnce() = runTest {
        val first = ServerSocket()
        upgrade(first)
        lateinit var sync: SyncController
        var liveWhileBusy: Boolean? = null
        // The media sync after the first round over the socket: the server closes the socket meanwhile
        // (on a half-open path this call can wait a minute per request).
        val base = fakeStore { ok }
        val store = object : AccountStoreInterface by base {
            override fun syncMedia(http: HttpTransport, optionsJson: String): String {
                if (liveWhileBusy == null && sync.live.value) {
                    first.socket!!.close(1000, null)
                    val end = System.nanoTime() + 5_000_000_000
                    while (sync.live.value && System.nanoTime() < end) Thread.sleep(5)
                    liveWhileBusy = sync.live.value
                }
                return """{"uploaded":0,"downloaded":0}"""
            }
        }
        sync = controller(store).first
        sync.setForeground(true)
        until("media sync after the first live round") { liveWhileBusy != null }
        assertEquals(false, liveWhileBusy)
    }

    @Test
    fun aTokenThatRunsOutOpensTheSocketAgainAtOnce() = runTest {
        val first = ServerSocket(closeWith = SyncController.CLOSE_TOKEN_EXPIRED)
        upgrade(first)
        val second = ServerSocket()
        upgrade(second)
        val (sync, _) = controller(fakeStore { ok })
        sync.setForeground(true)
        until("second socket registered") { second.requests.get() == 1 && sync.live.value }
        assertEquals("no backoff after 4001", listOf(0L, 0L), syncs)
    }

    /**
     * The issuer's tokens expire at once (or the server's clock is ahead):
     * each new socket closes with 4001 before any message. A new socket
     * comes at once only the first time; then the backoff applies. Before,
     * every 4001 opened the next socket and sent a POST with no wait.
     */
    @Test
    fun socketsThatCloseWith4001BeforeAnyMessageBackOff() = runTest {
        val most = object : Random() {
            override fun nextBits(bitCount: Int) = error("not used")
            override fun nextLong(until: Long) = until - 1
        }
        val sockets = List(3) { ServerSocket(closeOnOpen = SyncController.CLOSE_TOKEN_EXPIRED) }
        sockets.forEach(::upgrade)
        val (sync, _) = controller(fakeStore { ok }, random = most)
        sync.setForeground(true)
        // A new socket at once after the first 4001.
        until("second socket closed") { sockets[1].closed && !sync.live.value && !sync.status.value.running }
        val closedAt = testScheduler.currentTime
        for (i in 0 until 20) {
            Thread.sleep(10)
            runCurrent()
        }
        assertNull("no third socket before the backoff", sockets[2].socket)
        advanceTimeBy(1_999)
        runCurrent()
        assertNull(sockets[2].socket)
        advanceTimeBy(1)
        until("third socket after the backoff") { sockets[2].closed }
        assertEquals(closedAt + 2_000, syncs.last())
    }

    @Test
    fun liveRepliesAndPushesAreToldApart() {
        assertEquals(true, isLiveReply(REPLY))
        assertEquals(false, isLiveReply(PUSH))
        // A map of 24 entries has its length in the next byte.
        assertEquals(false, isLiveReply(byteArrayOf(0xb8.toByte(), 24, 0x00, 0x40)))
        assertEquals(true, isLiveReply(byteArrayOf(0xbf.toByte(), 0x00, 0x01)))
        assertNull("a zstd frame", isLiveReply(byteArrayOf(0x28, 0xb5.toByte(), 0x2f, 0xfd.toByte(), 0)))
        assertNull(isLiveReply(ByteArray(0)))
    }

    private companion object {
        const val FIVE_MIN = 5 * 60_000L

        val REQUEST = byteArrayOf(0xa0.toByte())

        /** `{0: 0}`: an answer (an integer at key 0). */
        val REPLY = byteArrayOf(0xa1.toByte(), 0x00, 0x00)

        /** `{0: h''}`: a push (the epoch, bytes, at key 0). */
        val PUSH = byteArrayOf(0xa1.toByte(), 0x00, 0x40)

        /** Wall time at the start of each test; the clock is EPOCH + virtual time. */
        const val EPOCH = 1_800_000_000_000L
    }
}
