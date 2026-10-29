package dev.inza.app

import dev.inza.app.ui.contentHtml
import dev.inza.app.ui.editedNote
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Test

/** The note editor writes back only the HTML it shows (DECK_DESIGN §4 parts, §7 media). */
class NoteEditorTest {
    private fun json(text: String): JsonObject = Json.parseToJsonElement(text).jsonObject

    private val note = json(
        """
        {"id": "n1", "type": "prompt_response", "language": "ja",
         "prompt": [{"html": "私", "media": [{"kind": "audio", "src": "assets/audio/w.mp3", "side": "back"}]}],
         "answer": [
           {"label": "Meaning", "html": "I"},
           {"label": "Example", "html": "<mark>私</mark>はアンです。", "media": [{"kind": "image", "src": "assets/images/a.webp", "alt": "A man"}]},
           {"label": "Notes", "html": "Also わたくし."}
         ],
         "hint": "pronoun",
         "tags": ["jlpt/n5"]}
        """,
    )

    @Test
    fun clearingAPartKeepsItsMediaButDropsALabelOnlyPart() {
        val edited = editedNote(note, mapOf("answer" to listOf("I (polite)", "", "")), "jlpt/n5")
        assertEquals(
            json(
                """
                {"answer": [
                  {"label": "Meaning", "html": "I (polite)"},
                  {"label": "Example", "media": [{"kind": "image", "src": "assets/images/a.webp", "alt": "A man"}]}
                ]}
                """,
            )["answer"],
            edited["answer"],
        )
        // Keys the editor does not show stay as they were.
        assertEquals(note["prompt"], edited["prompt"])
        assertEquals(note["language"], edited["language"])
    }

    @Test
    fun aClearedFieldIsRemovedAndANewOneIsAString() {
        val edited = editedNote(note, mapOf("hint" to listOf("  "), "reverse" to listOf("I (polite)")), "")
        assertEquals(null, edited["hint"])
        assertEquals("\"I (polite)\"", edited["reverse"].toString())
        assertEquals("no tags is no `tags` key", null, edited["tags"])
        assertEquals(listOf("I (polite)"), contentHtml(edited["reverse"]))
    }

    @Test
    fun tagsSplitOnAnyWhitespaceOnce() {
        val edited = editedNote(note, emptyMap(), " jlpt/n5\tpronoun\n\njlpt/n5 ")
        assertEquals("""["jlpt/n5","pronoun"]""", edited["tags"].toString())
    }

    @Test
    fun anUnchangedNoteIsEqualToTheStoredOne() {
        val shown = listOf("prompt", "answer", "hint", "reverse", "personal").associateWith { contentHtml(note[it]) }
        assertEquals(note, editedNote(note, shown, "jlpt/n5"))
    }
}
