package dev.inza.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import dev.inza.app.core.AppJson
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.ImportPreview
import dev.inza.app.core.Pick
import dev.inza.app.ui.ImportPreviewContent
import dev.inza.cardview.theme.InzaTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The import preview with what core round 10 adds, and with long lists (DECK_DESIGN §11 Preview). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w411dp-h891dp-xhdpi")
class ImportPreviewTest {
    @get:Rule
    val compose = createComposeRule()

    private fun preview(renames: Int) = AppJson.decodeFromString(
        ImportPreview.serializer(),
        """{"package_id":"me/deck","title":"Deck","events":1,
            "target":{"deck_id":"me/deck","mode":"update","default_mode":"update","candidates":[{"id":"me/deck","title":"Deck"}]},
            "updated":[{"note_id":"n1","conflicts":[{"field":"answer","base":"Old answer","learner":"My answer","package":"New answer","chosen":"learner"}]}],
            "deck_conflicts":[{"field":"description","base":"Old text","learner":"My text","package":"Their text","chosen":"learner"}],
            "renames":[${(1..renames).joinToString(",") { """{"old_note":"old$it","new_note":"new$it","accepted":true}""" }}]}""",
    )

    /**
     * Deck details that the learner and the package both changed showed
     * nowhere, and the app sent no choice for them; neither showed what
     * the last import had (FieldConflict.base).
     */
    @Test
    fun deckConflictsShowWithTheLastImportAndTakeAChoice() {
        var choices by mutableStateOf(ImportChoices())
        val preview = preview(1)
        compose.setContent { InzaTheme(false) { ImportPreviewContent(preview, choices, { choices = choices.it() }) {} } }
        compose.onNodeWithTag("import-list").performScrollToNode(hasText("Their text"))
        compose.onNodeWithText("Last import: Old text").assertExists()
        compose.onNodeWithText("Their text").performClick()
        assertEquals(mapOf("description" to Pick.Package), choices.deckConflicts)
        assertTrue(choices.toJson(), choices.toJson().contains(""""deck_conflicts":{"description":"package"}"""))
        compose.onNodeWithTag("import-list").performScrollToNode(hasText("Last import: Old answer"))

        // One pick for all covers the deck's conflicts too.
        choices = choices.pickAll(Pick.Learner)
        assertEquals(emptyMap<String, Pick>(), choices.deckConflicts)
    }

    /** A re-import that renames 3000 notes composed all of their rows in one list item. */
    @Test
    fun aLongListOfRenamesComposesOnlyWhatShows() {
        val preview = preview(3_000)
        compose.setContent { InzaTheme(false) { ImportPreviewContent(preview, ImportChoices(), {}) {} } }
        compose.onNodeWithTag("import-list").performScrollToNode(hasText("old1 → new1"))
        val rows = compose.onAllNodesWithText("→ new", substring = true).fetchSemanticsNodes().size
        assertTrue("$rows rows composed", rows in 1..60)
    }

    /** A note that was archived or deleted and comes back is in `updated` with `restored`: it counted as updated. */
    @Test
    fun aRestoredNoteCountsAsRestored() {
        val preview = AppJson.decodeFromString(
            ImportPreview.serializer(),
            """{"package_id":"me/deck","title":"Deck","target":{"deck_id":"me/deck","mode":"update","default_mode":"update"},
                "updated":[{"note_id":"a","restored":true},{"note_id":"b","package_fields":["answer"]}]}""",
        )
        compose.setContent { InzaTheme(false) { ImportPreviewContent(preview, ImportChoices(), {}) {} } }
        compose.onNodeWithText("1 updated · 1 restored").assertExists()
    }
}
