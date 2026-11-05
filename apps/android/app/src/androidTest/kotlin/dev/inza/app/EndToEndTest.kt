package dev.inza.app

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performCustomAccessibilityActionWithLabel
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.unit.dp
import androidx.test.espresso.intent.Intents
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.inza.app.core.AppJson
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.NoteView
import dev.inza.app.core.SearchQuery
import dev.inza.app.sync.OkHttpTransport
import dev.inza.app.ui.editedNote
import dev.inza.app.sync.SyncOutcome
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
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
import java.util.zip.ZipInputStream

/**
 * The app on an emulator, through its UI: import from a picked file,
 * export, a real picture and a video on a card, and (with `-e server
 * <url>`, a local server with the development issuer) sign-in errors,
 * sync, and offline.
 */
@OptIn(ExperimentalTestApi::class)
@RunWith(AndroidJUnit4::class)
class EndToEndTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)
    private val instrumentation = d.instrumentation

    @get:Rule
    val onFailure = d.screenshotOnFailure()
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

    /**
     * This run's deck ID. A deck deleted by an earlier run keeps its notes'
     * tombstones, and an import does not bring deleted notes back without
     * asking (DECK_DESIGN §11), so each run imports a new deck.
     */
    private val deckId = "test/media-${System.currentTimeMillis()}"

    private fun importPicked(name: String, title: String) = d.importPicked(d.packageFile(name, deckId), title)

    @Test
    fun aRecreatedActivityKeepsItsScreen() {
        d.waitFor("Settings").performClick()
        d.waitFor("Appearance")
        compose.activityRule.scenario.recreate()
        d.waitFor("Appearance")
    }

    @Test
    fun aPickedPackageImportsAndExportsWithItsIds() {
        importPicked("media-deck", "Media test")
        assertEquals(listOf(deckId), runBlocking { graph.core.decks().map { it.packageId ?: it.id } })

        val exported = File(instrumentation.targetContext.filesDir, "test/export.zip").apply { delete() }
        d.answerPicker(Intent.ACTION_CREATE_DOCUMENT, Uri.fromFile(exported))
        compose.waitUntil(10_000) { compose.onAllNodes(hasText("Media test")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Media test").performCustomAccessibilityActionWithLabel("Deck options")
        compose.onNodeWithText("Export").performClick()
        d.waitFor("Exported Media test.")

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
        d.save(instrumentation.uiAutomation.takeScreenshot()!!, "home-notice")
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
        d.save(compose.onRoot().captureToImage().asAndroidBitmap(), "picture-card")
        assertEquals("one node says the alt text", 1, compose.onAllNodes(alt, useUnmergedTree = true).fetchSemanticsNodes().size)

        compose.onNodeWithText("Show answer").performClick()
        d.waitFor("Good").performClick()

        // Autoplay (on by default) plays the front's video, and moves on when it ends (2 s).
        val playback = graph.playback
        compose.waitUntil(10_000) { playback.playing.value != null }
        val started = System.currentTimeMillis()
        compose.waitUntil(10_000) { playback.playing.value == null }
        // Played to its end, not stopped early (PlaybackTest covers the limits for a video that never ends).
        val played = System.currentTimeMillis() - started
        assertTrue("played $played ms of a 2 s video", played >= 1_800)
        // The system's screenshot: a Compose capture leaves out the video's surface.
        d.save(instrumentation.uiAutomation.takeScreenshot()!!, "video-card")
    }

    @Test
    fun signInErrorsSayWhatToFix() {
        val url = server
        assumeTrue("needs -e server <url>", url != null)
        d.waitFor("Settings").performClick()
        val field = compose.onNodeWithContentDescription("https://inza.example.com")
        field.performTextReplacement("inza dot example")
        d.waitFor("Use").performClick()
        d.waitFor("Enter the server's address, such as https://inza.example.com.")

        // A port in this test's range where nothing listens.
        field.performTextReplacement("http://10.0.2.2:18599")
        d.waitFor("Use").performClick()
        d.waitFor("The server cannot be reached. Check its address and the network.")

        field.performTextReplacement(url!!)
        d.waitFor("Use").performClick()
        d.waitFor("signs in by account name only")
    }

    @Test
    fun changesSyncAndAnOfflineDeviceRetriesByItself() {
        val url = server
        assumeTrue("needs -e server <url>", url != null)
        graph.account.setServerUrl(url!!).getOrThrow()
        d.waitFor("Settings").performClick()
        compose.waitUntil(20_000) { compose.onAllNodes(hasContentDescription("Account name")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithContentDescription("Account name").performTextReplacement("e2e-${System.currentTimeMillis()}")
        compose.onNode(hasText("Sign in") and androidx.compose.ui.test.hasClickAction()).performClick()
        d.waitFor("Signed in as e2e-")
        compose.waitUntil(20_000) { graph.sync.status.value.outcome is SyncOutcome.Synced }
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }

        // Offline: the import stays on the device and waits; the app says so and tries again.
        d.shell("cmd connectivity airplane-mode enable")
        importPicked("media-deck", "Media test")
        compose.waitUntil(20_000) { graph.sync.status.value.outcome is SyncOutcome.WillRetry }
        d.waitFor("The server cannot be reached. Trying again in")

        // The network comes back: a sync runs without a tap, and the server confirms every change.
        d.shell("cmd connectivity airplane-mode disable")
        compose.waitUntil(60_000) { (graph.sync.status.value.outcome as? SyncOutcome.Synced)?.waiting == 0 }
        d.waitFor("Synced just now")
        compose.waitUntil(30_000) { runBlocking { graph.core.mediaStatus().pendingUpload } == 0 }
        // The app is open, so the live socket opens again too.
        d.until("live socket open again") { graph.sync.live.value }
    }

    /**
     * Two devices change the same field: the deck list counts the issue, and
     * Sync issues settles it with a value the learner writes (SYNC_DESIGN
     * §6.2), which every device then has.
     */
    @Test
    fun aConflictSettlesWithANewValue() {
        assumeTrue("needs -e server <url>", server != null)
        d.signIn("e2e-conflict-${System.currentTimeMillis()}")
        val key = runBlocking {
            val core = graph.core
            val deck = core.applyImport(core.prepareImport(d.packageFile("media-deck", deckId).absolutePath), ImportChoices()).deckId
            core.search(SearchQuery(deck = deck, text = "Mandelbrot")).rows.first().noteKey
        }
        val synced = System.currentTimeMillis()
        graph.sync.syncNow()
        d.until("the import on the server") { d.settledAfter(synced) }

        // Both edits from the same base, before either device sees the other's: a conflict in
        // either push order. (The live socket brings the other's edit at once once it syncs.)
        d.replica().use { other ->
            val note = AppJson.decodeFromString(NoteView.serializer(), other.call("note", """{"key":"$key"}""")).note
            val edited = editedNote(note, mapOf("answer" to listOf("Set A")), "")
            other.call("edit_note", buildJsonObject { put("key", key); put("note", edited) }.toString())
            runBlocking {
                val mine = graph.core.note(key).note
                graph.core.editNote(key, editedNote(mine, mapOf("answer" to listOf("Set B")), ""))
            }
            other.sync(OkHttpTransport(graph.account.serverUrl, runBlocking { graph.signIn.accessToken() }!!))
        }
        val edited = System.currentTimeMillis()
        graph.sync.syncNow()
        d.until("the conflict pulled") { d.settledAfter(edited) }

        d.waitFor("sync issue to settle")
        d.waitFor("Review").performClick()
        d.waitFor("Edited on two devices")
        compose.onNodeWithContentDescription("New value for Answer").performTextReplacement("The Mandelbrot set, both edits")
        d.waitFor("Keep chosen versions").performClick()
        d.waitFor("No sync issues")
        assertEquals(JsonPrimitive("The Mandelbrot set, both edits"), contentValue(runBlocking { graph.core.note(key).note["answer"] }))
    }

    /** A content value as one HTML string: the short form, or a list of one part. */
    private fun contentValue(v: JsonElement?) =
        (v as? JsonArray)?.single()?.let { (it as JsonObject)["html"] } ?: v
}
