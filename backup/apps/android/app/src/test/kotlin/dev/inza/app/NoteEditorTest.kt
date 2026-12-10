package dev.inza.app

import dev.inza.app.ui.contentHtml
import dev.inza.app.ui.editableFields
import dev.inza.app.ui.editedNote
import dev.inza.app.ui.nextClozeId
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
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

    /** IDs are never renumbered (DECK_DESIGN §10): a new cloze takes the next number after the highest, across parts. */
    @Test
    fun aNewClozeTakesTheNextUnusedId() {
        assertEquals("c1", nextClozeId(listOf("No cloze yet.")))
        assertEquals("c10", nextClozeId(listOf("""<span data-cloze="c2">a</span>""", """<span data-cloze='c9'>b</span> <span data-cloze="c1">c</span>""")))
    }

    /** DECK_DESIGN §8: an occlusion note has an optional `extra`, shown on the back. */
    @Test
    fun anOcclusionNoteShowsItsExtra() {
        assertEquals(listOf("prompt", "extra", "personal"), editableFields("occlusion").map { it.key })
    }

    @Test
    fun aTypedAnswerIsSetTrimmedOrRemoved() {
        assertEquals("\"der Tisch\"", editedNote(note, emptyMap(), "jlpt/n5", typed = " der Tisch ")["typed"].toString())
        assertEquals(null, editedNote(JsonObject(note + ("typed" to JsonPrimitive("x"))), emptyMap(), "jlpt/n5", typed = " ")["typed"])
        assertEquals("not shown: kept", note, editedNote(note, emptyMap(), "jlpt/n5"))
    }
}
