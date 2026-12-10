package dev.inza.app

import android.content.Context
import android.net.Uri
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.core.app.ApplicationProvider
import dev.inza.app.account.Account
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.SearchQuery
import dev.inza.app.ui.Host
import dev.inza.app.ui.ImportModel
import dev.inza.app.ui.ImportPhase
import dev.inza.app.ui.ImportScreen
import dev.inza.app.ui.ImportSource
import dev.inza.app.ui.Route
import dev.inza.app.ui.ScreenContext
import dev.inza.cardview.theme.InzaTheme
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

/** The import screen against the real core: the learner's choices before Apply (DECK_DESIGN §11). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w411dp-h2400dp-xhdpi")
class ImportScreenTest {
    @get:Rule
    val compose = createComposeRule()

    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val graph = AppGraph(context, Account(context))

    @After
    fun close() = graph.close()

    private object NoHost : Host {
        override fun pickPackage() = Unit
        override fun exportPackage(deckId: String, title: String, personal: Boolean) = Unit
        override fun openBrowser(url: Uri) = Unit
        override fun setDarkBars(dark: Boolean) = Unit
    }

    /** Runs what waits on the main looper: the apply runs in the graph's scope, which the compose rule does not idle. */
    private fun mainIdle() = org.robolectric.Shadows.shadowOf(android.os.Looper.getMainLooper()).idle()

    private fun restored(id: String) =
        compose.onNodeWithContentDescription("Restore $id").fetchSemanticsNode().config.getOrNull(SemanticsProperties.StateDescription) == "On"

    private fun until(what: String, done: () -> Boolean) {
        val end = System.nanoTime() + 20_000_000_000
        while (!done()) {
            check(System.nanoTime() < end) { "timed out: $what" }
            mainIdle()
            Thread.sleep(5)
        }
    }

    /**
     * The core reads a new deck's media from the staged copy of the package
     * when it applies, so the copy stays until the import ends, and goes
     * when the import's route leaves.
     */
    @Test
    fun aNewDeckReadsItsMediaFromTheStagedCopy() {
        val staged = File(context.cacheDir, "import")
        graph.nav.push(Route.Import(ImportSource.Sample))
        val model = graph.nav.retain("import") { ImportModel(graph.core, graph.scope, staged) { context.assets.open("sample/kaishi.zip") } }
        until("the preview") { model.phase is ImportPhase.Preview }
        var imported: String? = null
        model.apply { imported = it }
        until("the apply") { imported != null || model.phase is ImportPhase.Failed }
        assertEquals(ImportPhase.Done, model.phase)
        assertTrue("the media are stored", runBlocking { graph.core.mediaStatus() }.local > 0)

        graph.nav.pop()
        until("the staged copy goes") { staged.list().isNullOrEmpty() }
    }

    /** Two taps in one frame, before either preview is back: both count, in the screen and in the import. */
    @Test
    fun twoQuickChoicesBothCount() {
        val core = graph.core
        val deck = runBlocking {
            val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
            core.deleteNote("$deck:oxygen")
            core.deleteNote("$deck:de-tisch")
            deck
        }
        graph.nav.push(Route.Import(ImportSource.Sample))
        compose.setContent { InzaTheme(false) { ImportScreen(ScreenContext(graph, graph.nav, NoHost, wide = false) {}, ImportSource.Sample) } }
        compose.waitUntil(20_000) { compose.onAllNodes(hasContentDescription("Restore de-tisch")).fetchSemanticsNodes().isNotEmpty() }

        val taps = listOf("oxygen", "de-tisch").map { compose.onNodeWithContentDescription("Restore $it").fetchSemanticsNode().config[SemanticsActions.OnClick].action!! }
        compose.runOnUiThread { taps.forEach { it() } }
        compose.waitUntil(20_000) { restored("oxygen") && restored("de-tisch") }
        // The previews are back (the cards fact counts the restored cards), and both rows stay restored.
        compose.waitUntil(20_000) { compose.onAllNodes(hasText("5 kept")).fetchSemanticsNodes().isEmpty() }
        assertTrue(restored("oxygen") && restored("de-tisch"))

        compose.onNodeWithTag("apply").performScrollTo().performClick()
        compose.waitUntil(20_000) { mainIdle(); runBlocking { core.search(SearchQuery(deck = deck)).rows.size } == 7 }
        // The core read the media from the staged copy while it applied; the copy goes with the screen.
        compose.waitUntil(20_000) { mainIdle(); graph.nav.top == Route.Home && File(context.cacheDir, "import").list().isNullOrEmpty() }
    }
}
