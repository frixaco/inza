package dev.inza.app

import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.performClick
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.inza.app.core.ImportChoices
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** The tablet's two panes when the window changes: split screen, portrait, a recreated activity. */
@RunWith(AndroidJUnit4::class)
class TabletTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)

    @After
    fun tearDown() {
        d.shell("wm size reset")
    }

    private fun shown(text: String) = compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()

    @Test
    fun anOpenDeckStaysOpenWhenTheWindowNarrows() {
        val metrics = d.instrumentation.targetContext.resources.displayMetrics
        assumeTrue("needs a window of two panes", metrics.widthPixels / metrics.density >= 840)
        runBlocking {
            val core = d.graph.core
            core.applyImport(core.prepareImport(d.generatedPackage("tablet/narrow", "Tablet deck", 5).absolutePath), ImportChoices())
        }
        d.waitFor("Tablet deck").performClick()
        d.waitFor("Show answer")
        // Two panes: the deck list stays beside the open deck.
        assertTrue(shown("Today"))

        // Half the width, as in split screen: one pane, and it keeps the open deck.
        d.shell("wm size ${metrics.widthPixels / 2}x${metrics.heightPixels}")
        compose.waitUntil(20_000) { !shown("Today") && shown("Show answer") }

        // Recreated (a font change, the process back from the background): still open.
        compose.activityRule.scenario.recreate()
        d.waitFor("Show answer")

        // Back leaves the deck for the deck list.
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitUntil(20_000) { shown("Today") && !shown("Show answer") }
    }
}
