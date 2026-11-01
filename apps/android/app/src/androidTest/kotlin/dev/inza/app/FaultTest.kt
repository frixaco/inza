package dev.inza.app

import android.os.Process
import android.os.StatFs
import android.util.Log
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.espresso.intent.Intents
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.inza.app.core.AppJson
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.STORAGE_FULL
import dev.inza.app.core.SearchQuery
import dev.inza.app.core.toUserError
import dev.inza.app.sync.OkHttpTransport
import dev.inza.app.sync.SyncController
import dev.inza.app.sync.SyncOutcome
import dev.inza.app.ui.Route
import dev.inza.app.ui.syncLine
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Faults against a real local server, through the fault proxy
 * (`apps/android/faults`; `-e server <proxied url> -e proxy <control
 * url>`): connections cut in the middle of a sync and of media transfers,
 * error statuses, a socket that closes or goes half-open, a server
 * restart, a full disk, an activity recreated in the middle of an import,
 * and a process killed in the middle of a sync. Each run signs in to a
 * new account; tests check what the server has through a second replica
 * in this process.
 *
 * The server restart (`-e host 1`) waits for a mark that
 * `apps/android/faults/hostwatch.sh` answers; the killed process runs in
 * two phases (see its test and `apps/android/faults/README.md`).
 */
@RunWith(AndroidJUnit4::class)
class FaultTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)
    private val graph get() = d.graph
    private val core get() = graph.core

    @get:Rule
    val onFailure = d.screenshotOnFailure()

    @Before
    fun setUp() {
        assumeTrue("needs -e server <url> -e proxy <url>", d.server != null && d.proxy != null)
        Intents.init()
        d.fault("mode?name=api&mode=pass")
        d.fault("mode?name=s3&mode=pass")
        // The second phase of the killed-process test keeps the account of the first.
        if (d.arg("phase") != "check" && graph.account.session.value?.account != ACCOUNT) d.signIn(ACCOUNT)
        graph.sync.syncNow()
        d.until("signed in and synced", 60_000) { d.settled }
    }

    @After
    fun tearDown() {
        Intents.release()
        d.fault("mode?name=api&mode=pass")
        d.fault("mode?name=s3&mode=pass")
        d.shell("cmd connectivity airplane-mode disable")
        d.shell("rm -f /data/local/tmp/inza-fill")
    }

    /** When the test last changed the account; a sync after it carries the change. */
    private var changedAt = 0L

    private fun deckId(name: String) = "fault/$name-${System.currentTimeMillis()}"

    /** Imports a generated deck through the core, as the import screen does. */
    private fun importGenerated(id: String, notes: Int, blobBytes: Int = 0): String = runBlocking {
        changedAt = System.currentTimeMillis()
        val pkg = core.prepareImport(d.generatedPackage(id, id, notes, blobBytes).absolutePath)
        core.applyImport(pkg, ImportChoices()).deckId
    }

    private fun localCards(deck: String) = runBlocking { core.search(SearchQuery(deck = deck)).rows.size }

    private fun cards(store: AccountStore, deck: String): Int =
        AppJson.parseToJsonElement(store.call("search", """{"query":{"deck":"$deck","limit":1}}""")).jsonObject["total"]!!.jsonPrimitive.int

    /** The proxy's counters for route [name] (`api` or `s3`): `cut` connections, `bytesUp`. */
    private fun stats(name: String) = AppJson.parseToJsonElement(d.fault("stats")).jsonObject.getValue(name).jsonObject

    private fun cuts(name: String): Int = stats(name).getValue("cut").jsonPrimitive.int

    @Test
    fun aSyncCutInTheMiddleIsSentAgainAndLosesNothing() {
        // Each connection to the API dies after 64 KiB from the device; the import is larger.
        d.fault("mode?name=api&mode=cut&bytes=65536&dir=up")
        d.until("socket dropped") { !graph.sync.live.value }
        val deck = importGenerated(deckId("cut"), 3_000)
        d.until("a cut sync that will retry", 60_000) { d.outcome is SyncOutcome.WillRetry && cuts("api") > 0 }

        d.fault("mode?name=api&mode=pass")
        d.until("synced after the network came back", 330_000) { d.settledAfter(changedAt) }
        d.until("live again") { graph.sync.live.value }
        val replica = d.replica()
        assertEquals(3_000, localCards(deck))
        assertEquals("the server has every note once", 3_000, cards(replica, deck))
    }

    /**
     * Phase 1 of 2 (`-e phase kill`, then `-e phase check` without clearing
     * the app, and with the proxy set back to `pass`: the dead process does
     * not do it): the server gets the upload, the answer never comes, and
     * the process dies.
     */
    @Test
    fun aProcessKilledInTheMiddleOfASync1Dies() {
        assumeTrue(d.arg("phase") == "kill")
        d.fault("mode?name=api&mode=mute")
        d.until("socket dropped") { !graph.sync.live.value }
        val before = bytesUp()
        val deck = importGenerated(deckId("killed"), 3_000)
        d.mark("killed", deck)
        // The upload is through when no more bytes go up for 2 s.
        var last = before
        d.until("upload sent", 120_000) {
            val now = bytesUp()
            (now - before > 10_000 && now == last).also { last = now; Thread.sleep(2_000) }
        }
        Log.i("InzaFault", "killed after ${last - before} bytes up")
        Process.killProcess(Process.myPid())
    }

    /** Phase 2 of 2: the started-again app sends the change again; the server keeps each note once. */
    @Test
    fun aProcessKilledInTheMiddleOfASync2LosesNothing() {
        assumeTrue(d.arg("phase") == "check")
        val deck = d.mark("killed")!!
        d.until("synced", 330_000) { d.settled }
        assertEquals(3_000, localCards(deck))
        assertEquals("the server has every note once", 3_000, cards(d.replica(), deck))
    }

    private fun bytesUp(): Long = stats("api").getValue("bytesUp").jsonPrimitive.long

    @Test
    fun aMediaUploadCutInTheMiddleIsSentAgain() {
        val deck = importGenerated(deckId("upload"), 1, blobBytes = 3 shl 20)
        d.fault("mode?name=s3&mode=cut&bytes=1000000&dir=up")
        graph.sync.syncNow()
        d.until("an upload cut", 60_000) { cuts("s3") > 0 }
        d.until("sync ends") { !graph.sync.status.value.running }
        assertEquals("the blob still waits", 1, runBlocking { core.mediaStatus().pendingUpload })

        d.fault("mode?name=s3&mode=pass")
        graph.sync.syncNow()
        d.until("uploaded", 60_000) { runBlocking { core.mediaStatus().pendingUpload } == 0 }
        val sha = runBlocking {
            val card = core.search(SearchQuery(deck = deck)).rows.first().cardId
            core.show(card, back = false).media.values.single().sha256
        }
        val local = runBlocking { core.media(sha) }!!
        val token = runBlocking { graph.signIn.accessToken() }!!
        val control = d.replica().fetchMedia(OkHttpTransport(graph.account.serverUrl, token), sha)
        assertTrue("a whole download is the file", control!!.contentEquals(local))
        val replica = d.replica()
        // A cut download returns nothing; the next try gets the whole checked file.
        d.fault("mode?name=s3&mode=cut&bytes=500000&dir=down")
        val cut = runCatching { replica.fetchMedia(OkHttpTransport(graph.account.serverUrl, token), sha) }
        assertTrue("a cut download is not a file: $cut", cut.getOrNull() == null)
        d.fault("mode?name=s3&mode=pass")
        val fetched = replica.fetchMedia(OkHttpTransport(graph.account.serverUrl, token), sha)
        assertTrue("the server's copy is this device's file", fetched!!.contentEquals(local))
    }

    @Test
    fun busyFailingAndTooOldServersAreToldApart() {
        // 429 with Retry-After: the next try waits as long as the server says.
        d.fault("mode?name=api&mode=status&code=429&retry_after=3&count=1&path=/v1/sync")
        d.until("socket dropped") { !graph.sync.live.value }
        val deck = importGenerated(deckId("busy"), 5)
        // The 429 came after the last poll that saw no retry, so a retry that follows Retry-After is
        // about 3 s after that poll; one from the app's own backoff (at most 1 s) is not. The 1 s
        // margins on both sides hold on a loaded machine.
        var before = System.currentTimeMillis()
        d.until("429", 30_000) {
            val t = System.currentTimeMillis()
            (d.outcome is SyncOutcome.WillRetry).also { if (!it) before = t }
        }
        val busy = d.outcome as SyncOutcome.WillRetry
        assertEquals("The server is busy.", busy.message)
        assertTrue("Retry-After 3 s: ${busy.atMs - before} ms after the last poll before it", busy.atMs - before >= 2_000)
        assertTrue("no later than Retry-After", busy.atMs <= System.currentTimeMillis() + 3_000)
        d.until("synced after Retry-After", 30_000) { d.settledAfter(changedAt) }

        // 5xx: backs off, then succeeds.
        d.fault("mode?name=api&mode=status&code=503&count=2&path=/v1/sync")
        importGenerated(deckId("fail"), 5)
        d.until("503", 30_000) { d.outcome is SyncOutcome.WillRetry }
        d.until("synced after 503s", 60_000) { d.settledAfter(changedAt) }

        // 426: this version is too old; no retry by itself, and the line says so.
        d.fault("mode?name=api&mode=status&code=426&count=1&path=/v1/sync")
        importGenerated(deckId("old"), 5)
        d.until("426", 30_000) { d.outcome == SyncOutcome.UpdateRequired(serverTooNew = false) }
        val line = syncLine(graph.sync.status.value, signedIn = true, System.currentTimeMillis())!!
        assertTrue(line.text, line.warn && line.text.contains("no longer accepts this version"))
        d.waitFor("no longer accepts this version")
        d.screenshot("fault-426")
        graph.sync.syncNow()
        d.until("synced after an update", 30_000) { d.settledAfter(changedAt) }
        assertEquals(5, cards(d.replica(), deck))
    }

    @Test
    fun aClosedSocketOpensAgainAndAChangeMeanwhileSyncs() {
        d.until("live") { graph.sync.live.value }
        d.fault("drop?name=api")
        d.until("socket closed") { !graph.sync.live.value }
        val deck = importGenerated(deckId("drop"), 5)
        d.until("live again", 30_000) { graph.sync.live.value }
        d.until("synced", 30_000) { d.settledAfter(changedAt) }
        assertEquals(5, cards(d.replica(), deck))
    }

    @Test
    fun aHalfOpenSocketIsFoundAndReplaced() {
        d.until("live") { graph.sync.live.value }
        // Nothing moves either way, and no side closes: pings find it.
        val start = System.currentTimeMillis()
        d.fault("mode?name=api&mode=blackhole")
        d.until("half-open socket found", 60_000) { !graph.sync.live.value }
        val found = System.currentTimeMillis() - start
        Log.i("InzaFault", "half-open socket found after $found ms")
        assertTrue("found in $found ms", found <= 2 * SyncController.PING_MS + 5_000)
        d.fault("mode?name=api&mode=pass")
        d.fault("drop?name=api")
        val deck = importGenerated(deckId("halfopen"), 5)
        d.until("live again", 120_000) { graph.sync.live.value }
        d.until("synced", 60_000) { d.settledAfter(changedAt) }
        assertEquals(5, cards(d.replica(), deck))
    }

    @Test
    fun theServerRestartsWhileTheAppIsOpen() {
        assumeTrue("needs the host script", d.arg("host") != null)
        d.until("live") { graph.sync.live.value }
        d.mark("restart", "now")
        d.until("socket lost in the restart", 60_000) { !graph.sync.live.value }
        val deck = importGenerated(deckId("restart"), 5)
        // The development issuer makes a new key when it starts, so its old tokens are refused:
        // the app says so and keeps the change (a real provider's tokens outlive a restart).
        d.until("server back", 180_000) { graph.sync.live.value || d.outcome == SyncOutcome.SignInExpired }
        if (d.outcome == SyncOutcome.SignInExpired) {
            d.waitFor("Sign in again to sync. Your changes are kept.")
            assertEquals(5, localCards(deck))
            d.signIn(ACCOUNT)
        }
        d.until("socket open again", 60_000) { graph.sync.live.value }
        d.until("synced", 60_000) { d.settledAfter(changedAt) }
        assertEquals(5, cards(d.replica(), deck))
    }

    @Test
    fun anImportOnAFullDiskFailsCleanlyAndWorksOnceThereIsSpace() {
        val free = StatFs(d.instrumentation.targetContext.filesDir.path).availableBytes
        // Leave about 3 MB. fallocate takes the space at once, where writing gigabytes of zeros took minutes.
        d.shell("fallocate -l ${free - (3 shl 20)} /data/local/tmp/inza-fill")
        d.until("disk full", 180_000) { StatFs(d.instrumentation.targetContext.filesDir.path).availableBytes < (8 shl 20) }
        val id = deckId("full")
        val file = d.generatedPackage(id, id, 20_000)
        changedAt = System.currentTimeMillis()
        val failed = runCatching { runBlocking { core.applyImport(core.prepareImport(file.absolutePath), ImportChoices()) } }
        Log.i("InzaFault", "import on a full disk: $failed")
        assertTrue("a full disk fails the import", failed.isFailure)
        assertEquals("the learner reads that the device is full", STORAGE_FULL, failed.exceptionOrNull()!!.toUserError().kind)
        assertTrue("nothing half-imported", runBlocking { core.decks() }.none { it.packageId == id || it.id == id })
        d.shell("rm -f /data/local/tmp/inza-fill")
        d.until("space back", 60_000) { StatFs(d.instrumentation.targetContext.filesDir.path).availableBytes > (100 shl 20) }
        val deck = runBlocking { core.applyImport(core.prepareImport(file.absolutePath), ImportChoices()).deckId }
        assertEquals(20_000, localCards(deck))
        d.until("synced", 900_000) { d.settledAfter(changedAt) }
    }

    @Test
    fun anImportSurvivesTheActivityBeingRecreated() {
        val id = deckId("recreate")
        changedAt = System.currentTimeMillis()
        d.importStart(d.generatedPackage(id, "Recreated", 20_000))
        d.waitFor("Importing Recreated", 60_000)
        compose.activityRule.scenario.recreate()
        // The import finishes in its transaction, the screen closes (it does not read the package
        // again and offer Apply a second time), the deck list shows it, and its change syncs.
        compose.waitUntil(120_000) { graph.nav.top == Route.Home }
        assertTrue("no second preview", compose.onAllNodes(hasTestTag("apply")).fetchSemanticsNodes().isEmpty())
        compose.waitUntil(60_000) { compose.onAllNodes(hasText("Recreated")).fetchSemanticsNodes().isNotEmpty() }
        val deck = runBlocking { core.decks() }.first { it.packageId == id || it.id == id }.id
        assertEquals(20_000, localCards(deck))
        d.until("the import reached the server", 900_000) { d.settledAfter(changedAt) }
        assertEquals(20_000, cards(d.replica(), deck))
    }

    @Test
    fun anotherAccountOnThisDeviceDoesNotGetThisAccountsDecks() {
        val deck = importGenerated(deckId("mine"), 3)
        d.until("synced") { d.settledAfter(changedAt) }
        graph.account.signOut()
        var signedInAt = System.currentTimeMillis()
        d.signIn("other-${System.currentTimeMillis()}")
        d.until("the other account synced", 120_000) { d.settledAfter(signedInAt) }
        assertEquals("the other account's server has none of this account's notes", 0, cards(d.replica(), deck))
        assertTrue("the other account's deck list is its own", runBlocking { d.graph.core.decks() }.isEmpty())

        // Back to the first account: its decks are there again.
        d.graph.account.signOut()
        signedInAt = System.currentTimeMillis()
        d.signIn(ACCOUNT)
        d.until("first account synced", 120_000) { d.settledAfter(signedInAt) }
        assertEquals(3, localCards(deck))
        d.waitFor(deck)
    }

    private companion object {
        /** One account for the run; the server keeps it. */
        val ACCOUNT = "fault-${System.currentTimeMillis()}"
    }
}
