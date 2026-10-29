package dev.inza.app

import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.espresso.intent.Intents
import androidx.test.ext.junit.runners.AndroidJUnit4
import android.util.Log
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Two emulators on one account, through the live socket. SYNC §1: other
 * online devices see a change in less than 2 seconds; §8.7: a device sends
 * its changes 2 seconds after the last one. So a change shows on the other
 * device within [LIMIT_MS] of being made. Run the reader on
 * one device, then the writer on the other, with `-e role reader|writer
 * -e account <name> -e deck <id> -e server <url> -e proxy <url>`; they
 * meet through the fault proxy's marks.
 *
 * The writer imports a deck with a picture; the reader sees it arrive and
 * shows the real picture. The reader answers a card; the writer sees the
 * counts change. Each side checks the time against the other's mark.
 */
@RunWith(AndroidJUnit4::class)
class LiveTest {
    private companion object {
        const val LIMIT_MS = dev.inza.app.sync.SyncController.DEBOUNCE_MS + 2_000
    }

    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)
    private val role = d.arg("role")
    private val account = d.arg("account")
    private val deck = d.arg("deck")

    @get:Rule
    val onFailure = object : org.junit.rules.TestWatcher() {
        override fun failed(e: Throwable, description: org.junit.runner.Description) {
            d.screenshot("failed-live-$role")
        }
    }

    @Before
    fun setUp() {
        assumeTrue("needs -e role, account, deck, server, proxy", role != null && account != null && deck != null && d.proxy != null)
        Intents.init()
    }

    @After
    fun tearDown() {
        Intents.release()
    }

    private fun live() {
        d.signIn(account!!)
        d.until("live socket open") { d.graph.sync.live.value }
    }

    private fun lag(label: String, seenMs: Long, key: String): Long {
        val sentMs = d.mark(key)!!.toLong()
        val lag = seenMs - sentMs
        Log.i("InzaLive", "$label: $lag ms")
        d.mark("$role-$label-ms", lag)
        assertTrue("$label took $lag ms", lag < LIMIT_MS)
        return lag
    }

    @Test
    fun twoDevicesSeeEachOthersChanges() {
        if (role == "reader") reader() else writer()
    }

    private fun reader() {
        live()
        d.mark("reader-ready", 1)

        // The writer's import arrives by itself.
        compose.waitUntil(120_000) { compose.onAllNodes(hasText("Media test")).fetchSemanticsNodes().isNotEmpty() }
        val seen = System.currentTimeMillis()
        d.until("writer's mark") { d.mark("writer-changed") != null }
        lag("deck-arrived", seen, "writer-changed")
        d.screenshot("live-reader-deck")

        // The picture comes from the writer's upload.
        compose.onNodeWithText("Media test").performClick()
        val alt = hasContentDescription("The Mandelbrot set in color")
        compose.waitUntil(60_000) {
            val nodes = compose.onAllNodes(alt)
            nodes.fetchSemanticsNodes().isNotEmpty() && distinctColors(nodes[0].captureToImage().asAndroidBitmap()) > 200
        }
        d.screenshot("live-reader-picture")
        compose.onNodeWithText("Show answer").performClick()
        d.waitFor("Good").performClick()
        d.mark("reader-answered", System.currentTimeMillis())
        val answeredAt = System.currentTimeMillis()
        d.until("answer confirmed") { d.settledAfter(answeredAt) }
        d.until("writer saw the answer", 60_000) { d.mark("writer-answer-seen-ms") != null }
        assertTrue(d.graph.sync.live.value)
    }

    private fun writer() {
        live()
        d.until("reader ready", 120_000) { d.mark("reader-ready") != null }
        val newBefore = 2
        val start = System.currentTimeMillis()
        d.importPicked(d.packageFile("media-deck", deck!!), "Media test")
        d.mark("writer-changed", System.currentTimeMillis())
        d.until("import confirmed") { d.settledAfter(start) }
        d.until("media uploaded") { runBlocking { d.graph.core.mediaStatus().pendingUpload } == 0 }

        fun newCards() = runBlocking { d.graph.core.summaries().first.firstOrNull()?.counts?.new }
        assertTrue(newCards() == newBefore)
        d.until("reader's answer arrives", 120_000) { newCards() == newBefore - 1 }
        val seen = System.currentTimeMillis()
        lag("answer-seen", seen, "reader-answered")
        d.screenshot("live-writer-deck")
        assertTrue(d.graph.sync.live.value)
    }
}
