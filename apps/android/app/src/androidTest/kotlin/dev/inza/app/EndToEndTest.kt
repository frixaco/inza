package dev.inza.app

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performCustomAccessibilityActionWithLabel
import androidx.test.espresso.intent.Intents
import androidx.test.espresso.intent.Intents.intending
import androidx.test.espresso.intent.matcher.IntentMatchers.hasAction
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.inza.app.sync.SyncOutcome
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipInputStream
import java.util.zip.ZipOutputStream

/**
 * The app on an emulator, through its UI: import from a picked file,
 * export, a real picture and a video on a card, and (with `-e server
 * <url>`, a local server with the development issuer) sign-in errors,
 * sync, and offline.
 */
@OptIn(androidx.compose.ui.test.ExperimentalTestApi::class)
@RunWith(AndroidJUnit4::class)
class EndToEndTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)
    private val instrumentation = d.instrumentation

    /** A screenshot of each failure, to see what the screen showed. */
    @get:Rule
    val onFailure = object : org.junit.rules.TestWatcher() {
        override fun failed(e: Throwable, description: org.junit.runner.Description) {
            d.screenshot("failed-${description.methodName}")
        }
    }
    private val graph get() = d.graph
    private val server: String? = d.server

    @Before
    fun clean() {
        Intents.init()
        // Signed out first, so the deletes never reach a server.
        graph.account.signOut()
        runBlocking { graph.core.decks().forEach { graph.core.deleteDeck(it.id) } }
    }

    @After
    fun release() {
        Intents.release()
        d.shell("cmd connectivity airplane-mode disable")
    }

    private fun waitFor(text: String, timeoutMs: Long = 20_000) = d.waitFor(text, timeoutMs)

    /**
     * This run's deck ID. A deck deleted by an earlier run keeps its notes'
     * tombstones, and an import does not bring deleted notes back without
     * asking (DECK_DESIGN §11), so each run imports a new deck.
     */
    private val deckId = "test/media-${System.currentTimeMillis()}"

    private fun importPicked(name: String, title: String) = d.importPicked(d.packageFile(name, deckId), title)

    private fun answerPicker(action: String, uri: Uri) = d.answerPicker(action, uri)

    private fun save(bitmap: Bitmap, name: String) = d.save(bitmap, name)

    private fun shell(command: String) = d.shell(command)

    @Test
    fun aPickedPackageImportsAndExportsWithItsIds() {
        importPicked("media-deck", "Media test")
        assertEquals(listOf(deckId), runBlocking { graph.core.decks().map { it.packageId ?: it.id } })

        val exported = File(instrumentation.targetContext.filesDir, "test/export.zip").apply { delete() }
        answerPicker(Intent.ACTION_CREATE_DOCUMENT, Uri.fromFile(exported))
        compose.waitUntil(10_000) { compose.onAllNodes(hasText("Media test")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Media test").performCustomAccessibilityActionWithLabel("Deck options")
        compose.onNodeWithText("Export").performClick()
        waitFor("Exported Media test.")

        val entries = mutableMapOf<String, ByteArray>()
        ZipInputStream(exported.inputStream()).use { zip ->
            generateSequence { zip.nextEntry }.forEach { entries[it.name] = zip.readBytes() }
        }
        val manifest = String(entries.entries.first { it.key.endsWith("deck.yaml") }.value)
        assertTrue(manifest, manifest.contains("id: $deckId"))
        val notes = entries.filterKeys { it.contains("notes/") }.values.joinToString("\n") { String(it) }
        assertTrue(notes, notes.contains("picture") && notes.contains("clip"))
        val picture = instrumentation.context.assets.open("media-deck/assets/images/mandelbrot.jpg").readBytes()
        assertTrue("the picture's bytes are exported unchanged", entries.entries.any { it.key.endsWith("mandelbrot.jpg") && it.value.contentEquals(picture) })
    }

    @Test
    fun aCardShowsTheRealPictureAndPlaysTheVideoToItsEnd() {
        importPicked("media-deck", "Media test")
        // The deck list has no bottom action, so the notice sits low; study keeps it above Show answer.
        val notice = compose.onNodeWithText("Imported Media test.")
        save(instrumentation.uiAutomation.takeScreenshot()!!, "home-notice")
        assertTrue("low on the deck list", compose.onRoot().getBoundsInRoot().bottom - notice.getBoundsInRoot().bottom < 64.dp)
        compose.waitUntil(10_000) { compose.onAllNodes(hasText("Media test")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Media test").performClick()
        compose.waitUntil(10_000) { compose.onAllNodes(androidx.compose.ui.test.hasTestTag("reveal")).fetchSemanticsNodes().isNotEmpty() }
        compose.waitForIdle()
        // The text sits 12 dp inside the bar.
        assertTrue("above Show answer", notice.getBoundsInRoot().bottom + 12.dp <= compose.onNodeWithTag("reveal").getBoundsInRoot().top)

        // New cards follow the package order: the picture first.
        // A decoded picture has many colors; the placeholder while it loads has two.
        val alt = hasContentDescription("The Mandelbrot set in color")
        compose.waitUntil(10_000) {
            val nodes = compose.onAllNodes(alt)
            nodes.fetchSemanticsNodes().isNotEmpty() && distinctColors(nodes[0].captureToImage().asAndroidBitmap()) > 200
        }
        save(compose.onRoot().captureToImage().asAndroidBitmap(), "picture-card")
        assertEquals("one node says the alt text", 1, compose.onAllNodes(alt, useUnmergedTree = true).fetchSemanticsNodes().size)

        compose.onNodeWithText("Show answer").performClick()
        waitFor("Good").performClick()

        // Autoplay (on by default) plays the front's video, and moves on when it ends (2 s).
        val playback = graph.playback
        compose.waitUntil(10_000) { playback.playing.value != null }
        compose.waitUntil(10_000) { playback.playing.value == null }
        // The system's screenshot: a Compose capture leaves out the video's surface.
        save(instrumentation.uiAutomation.takeScreenshot()!!, "video-card")
    }

    @Test
    fun signInErrorsSayWhatToFix() {
        val url = server
        assumeTrue("needs -e server <url>", url != null)
        waitFor("Settings").performClick()
        val field = compose.onNodeWithContentDescription("https://inza.example.com")
        field.performTextReplacement("inza dot example")
        waitFor("Use").performClick()
        waitFor("Enter the server's address, such as https://inza.example.com.")

        // A port in this test's range where nothing listens.
        field.performTextReplacement("http://10.0.2.2:18599")
        waitFor("Use").performClick()
        waitFor("The server cannot be reached. Check its address and the network.")

        field.performTextReplacement(url!!)
        waitFor("Use").performClick()
        waitFor("signs in by account name only")
    }

    @Test
    fun changesSyncAndAnOfflineDeviceRetriesByItself() {
        val url = server
        assumeTrue("needs -e server <url>", url != null)
        graph.account.setServerUrl(url!!).getOrThrow()
        waitFor("Settings").performClick()
        compose.waitUntil(20_000) { compose.onAllNodes(hasContentDescription("Account name")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("Account name").performTextReplacement("e2e-${System.currentTimeMillis()}")
        compose.onNode(hasText("Sign in") and androidx.compose.ui.test.hasClickAction()).performClick()
        waitFor("Signed in as e2e-")
        compose.waitUntil(20_000) { graph.sync.status.value.outcome is SyncOutcome.Synced }
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }

        // Offline: the import stays on the device and waits; the app says so and tries again.
        shell("cmd connectivity airplane-mode enable")
        importPicked("media-deck", "Media test")
        compose.waitUntil(20_000) { graph.sync.status.value.outcome is SyncOutcome.WillRetry }
        waitFor("The server could not be reached. Trying again in")

        // The network comes back: a sync runs without a tap, and the server confirms every change.
        shell("cmd connectivity airplane-mode disable")
        compose.waitUntil(60_000) { (graph.sync.status.value.outcome as? SyncOutcome.Synced)?.waiting == 0 }
        waitFor("Synced just now")
        compose.waitUntil(30_000) { runBlocking { graph.core.mediaStatus().pendingUpload } == 0 }
        // The app is open, so the live socket opens again too.
        d.until("live socket open again") { graph.sync.live.value }
    }
}
