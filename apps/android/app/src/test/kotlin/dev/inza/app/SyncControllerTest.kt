package dev.inza.app

import androidx.test.core.app.ApplicationProvider
import dev.inza.app.account.Account
import dev.inza.app.account.Secrets
import dev.inza.app.account.SignIn
import dev.inza.app.account.Tokens
import dev.inza.app.core.Core
import dev.inza.app.sync.SyncController
import dev.inza.app.sync.SyncOutcome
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
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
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

/** Tokens in the clear: Robolectric has no Android Keystore. */
object PlainSecrets : Secrets {
    override fun seal(plain: String) = plain
    override fun open(sealed: String) = sealed
}

/** An account signed in to [server] with a token that does not run out. */
fun signedInAccount(server: String): Account {
    val account = Account(ApplicationProvider.getApplicationContext(), PlainSecrets)
    account.setServerUrl(server).getOrThrow()
    account.storeTokens(Tokens("token"), account = "tester", tokenEndpoint = null)
    return account
}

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

    private fun TestScope.fakeStore(onSync: (HttpTransport) -> SyncSummary): AccountStoreInterface =
        object : AccountStoreInterface by unused {
            override fun sync(http: HttpTransport): SyncSummary {
                syncs += testScheduler.currentTime
                return onSync(http)
            }

            override fun syncMedia(http: HttpTransport, optionsJson: String) = """{"uploaded":0,"downloaded":0}"""
        }

    private fun TestScope.controller(
        store: AccountStoreInterface,
        account: Account = signedInAccount(server.url("/").toString()),
        random: Random = Random,
    ): Pair<SyncController, Core> {
        val core = Core(store, StandardTestDispatcher(testScheduler))
        val sync = SyncController(
            core = core,
            account = account,
            signIn = SignIn(account, OkHttpClient(), ""),
            syncStore = lazyOf(store),
            mediaStore = lazyOf(store),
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
        assertEquals(bounds.map { (it) / 2 }.take(waits.size), waits)
        val outcome = sync.status.value.outcome
        assertTrue("$outcome", outcome is SyncOutcome.WillRetry && outcome.message == "The server could not be reached.")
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
        assertEquals(SyncOutcome.UpdateRequired, sync.status.value.outcome)
        advanceTimeBy(30 * 60_000)
        assertEquals(2, syncs.size)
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

    private companion object {
        const val FIVE_MIN = 5 * 60_000L

        /** Wall time at the start of each test; the clock is EPOCH + virtual time. */
        const val EPOCH = 1_800_000_000_000L
    }
}
