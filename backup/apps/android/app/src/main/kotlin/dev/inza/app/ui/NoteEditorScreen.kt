package dev.inza.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import dev.inza.app.core.RecordStatus
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Picker
import dev.inza.app.ui.components.SectionHeading
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import androidx.compose.ui.unit.dp
import dev.inza.app.core.NoteView
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.DangerBtn
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Field
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.TextArea
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive

/** A content field the editor shows, with its name in the deck format (DECK_DESIGN §8), its label, and a hint. */
data class EditableField(val key: String, val label: String, val required: Boolean = false, val hint: String? = null)

private val Personal = EditableField("personal", "Personal notes", hint = "Your own notes, shown last on the back")
private val Extra = EditableField("extra", "Extra", hint = "Shown on the back")

/** The content fields of each note type, in the order of DECK_DESIGN §8; `personal` ends every type. */
fun editableFields(type: String?): List<EditableField> = when (type) {
    "prompt_response" -> listOf(
        EditableField("prompt", "Prompt", required = true),
        EditableField("answer", "Answer", required = true),
        EditableField("hint", "Hint", hint = "Shown before the answer when you ask for it"),
        EditableField("reverse", "Reverse card", hint = "Adds a card that asks the other way: this text on its front"),
    )
    "cloze" -> listOf(EditableField("text", "Text", required = true, hint = "Select words and choose Make cloze to hide them"), Extra)
    "occlusion" -> listOf(EditableField("prompt", "Prompt"), Extra)
    else -> emptyList()
} + Personal

/** The next unused cloze ID of a note (`c3` after `c1` and `c2`): IDs are never renumbered (DECK_DESIGN §10). */
fun nextClozeId(html: List<String>): String {
    val most = html.flatMap { h -> Regex("""data-cloze\s*=\s*["']c(\d+)["']""").findAll(h).map { it.groupValues[1].toInt() } }.maxOrNull() ?: 0
    return "c${most + 1}"
}

/** The colors a deck may use (DECK_DESIGN §6 Color). */
private val Colors = listOf("red", "orange", "yellow", "green", "blue", "purple", "gray")

/** The HTML of each part of a content value: one for a string, one per part for a list, one empty for none. */
fun contentHtml(value: JsonElement?): List<String> = when (value) {
    is JsonArray -> value.map { part -> (part as? JsonObject)?.get("html")?.jsonPrimitive?.contentOrNull.orEmpty() }
    is JsonPrimitive -> listOf(value.contentOrNull.orEmpty())
    else -> listOf("")
}

/**
 * [value] with the parts' HTML replaced by [html], keeping every other key
 * of each part (label, language, media). A part left with neither HTML nor
 * media goes; a field left with no parts is null (removed).
 */
fun withContentHtml(value: JsonElement?, html: List<String>): JsonElement? {
    if (value !is JsonArray) return html.firstOrNull()?.takeIf { it.isNotBlank() }?.let(::JsonPrimitive)
    val parts = value.mapIndexedNotNull { i, part ->
        val obj = part as? JsonObject ?: return@mapIndexedNotNull part
        val text = html.getOrNull(i).orEmpty()
        val rest = obj - "html"
        when {
            text.isNotBlank() -> JsonObject(rest + ("html" to JsonPrimitive(text)))
            (obj["media"] as? JsonArray)?.isNotEmpty() == true -> JsonObject(rest)
            else -> null
        }
    }
    return JsonArray(parts).takeIf { it.isNotEmpty() }
}

/**
 * [note] with the edited fields, tags, and [typed] answer (null: not shown,
 * blank: removed); every key the editor does not show stays as it was.
 */
fun editedNote(note: JsonObject, edits: Map<String, List<String>>, tags: String, typed: String? = null): JsonObject {
    val out = note.toMutableMap()
    if (typed != null) if (typed.isBlank()) out.remove("typed") else out["typed"] = JsonPrimitive(typed.trim())
    for ((key, html) in edits) {
        val value = withContentHtml(note[key], html)
        if (value == null) out.remove(key) else out[key] = value
    }
    val tagList = tags.split(Regex("\\s+")).filter { it.isNotEmpty() }.distinct()
    if (tagList.isEmpty()) out.remove("tags") else out["tags"] = JsonArray(tagList.map(::JsonPrimitive))
    return JsonObject(out)
}

/** The typed answer of a prompt and answer note; null for the other types, whose `typed` is not text. */
private fun typedText(note: JsonObject): String? =
    if (note["type"]?.jsonPrimitive?.contentOrNull == "prompt_response") (note["typed"] as? JsonPrimitive)?.contentOrNull.orEmpty() else null

private fun tagsText(note: JsonObject): String =
    (note["tags"] as? JsonArray)?.joinToString(" ") { it.jsonPrimitive.content }.orEmpty()

/**
 * The editor's text. It lives on the navigation stack ([Nav.retain]), so an
 * unsaved edit outlives a recreated activity; and once loaded, a sync while
 * editing does not overwrite it. Each part keeps its selection, for the tools.
 */
private class Draft {
    var note by mutableStateOf<NoteView?>(null)
    val edits = mutableStateMapOf<String, List<TextFieldValue>>()
    var tags by mutableStateOf("")
    var typed by mutableStateOf<String?>(null)

    fun html(): Map<String, List<String>> = edits.mapValues { (_, parts) -> parts.map { it.text } }
}

private val TypeNames = mapOf("prompt_response" to "Prompt and answer", "cloze" to "Cloze", "occlusion" to "Image occlusion")

@Composable
fun NoteEditorScreen(ctx: ScreenContext, key: String) {
    val loaded by ctx.graph.core.observe(key) { note(key) }
    val draft = ctx.nav.retain("edit:$key") { Draft() }
    if (draft.note == null) {
        loaded.value?.let { view ->
            val type = view.note["type"]?.jsonPrimitive?.contentOrNull
            editableFields(type).forEach { f -> draft.edits[f.key] = contentHtml(view.note[f.key]).map { TextFieldValue(it) } }
            draft.tags = tagsText(view.note)
            draft.typed = typedText(view.note)
            draft.note = view
        }
    }
    val n = draft.note
    when {
        n != null -> NoteEditor(ctx, n, loaded.value?.status ?: n.status, draft)
        else -> Screen("Edit note", ctx.nav::pop, "edit-note") { LoadPlaceholder(loaded, "Loading the note…") }
    }
}

@Composable
private fun NoteEditor(ctx: ScreenContext, view: NoteView, status: RecordStatus, draft: Draft) {
    val c = LocalInzaColors.current
    val core = ctx.graph.core
    val scope = rememberCoroutineScope()
    val type = view.note["type"]?.jsonPrimitive?.contentOrNull
    val fields = remember(view.key) { editableFields(type) }
    var error by remember { mutableStateOf<UserError?>(null) }
    var saving by remember { mutableStateOf(false) }
    val archived = status == RecordStatus.Archived
    val edited = editedNote(view.note, draft.html(), draft.tags, draft.typed)
    val dirty = !archived && edited != editedNote(view.note, fields.associate { it.key to contentHtml(view.note[it.key]) }, tagsText(view.note), typedText(view.note))
    var leaving by remember { mutableStateOf(false) }
    val leave = { if (dirty) leaving = true else ctx.nav.pop() }
    BackHandler(onBack = leave)

    fun run(block: suspend () -> Unit) {
        if (saving) return
        saving = true
        scope.launch {
            try {
                block()
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            } finally {
                saving = false
            }
        }
    }

    /** Wraps the selected text of a part in [open]…`</span>`, so learners make clozes and colors without markup (DECK_DESIGN §11). */
    fun wrap(field: String, i: Int, open: String, nothingSelected: String) {
        val parts = draft.edits[field].orEmpty()
        val part = parts.getOrNull(i) ?: return
        val sel = part.selection
        if (sel.collapsed) {
            error = UserError("invalid", nothingSelected)
            return
        }
        error = null
        val t = part.text
        val text = t.substring(0, sel.min) + open + t.substring(sel.min, sel.max) + "</span>" + t.substring(sel.max)
        draft.edits[field] = parts.toMutableList().also { it[i] = TextFieldValue(text, TextRange(sel.min + open.length, sel.max + open.length)) }
    }

    Screen("Edit note", leave, "edit-note", actions = {
        if (!archived) Btn("Save", { run { core.editNote(view.key, edited); ctx.notifyUndoable("Saved."); ctx.nav.pop() } }, kind = BtnKind.Solid, size = BtnSize.Sm, enabled = dirty && !saving)
    }) {
        Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState())) {
            Centered {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    T("${view.deckId} · ${view.noteId}", Type.meta, c.ink3, Modifier.weight(1f, fill = false))
                    Badge(TypeNames[type] ?: type ?: "note")
                }
                if (view.imported && !archived) T("From a deck package. Your edits stay when the deck updates, unless you pick the package's version.", Type.small, c.ink3)
                if (archived) {
                    Spacer(Modifier.height(12.dp))
                    Panel {
                        SettingRow("In the archive", "Its cards keep their history and are not studied. Restore it to study and edit it again.") {
                            Btn("Restore note", { run { core.restoreNote(view.key); ctx.notifyUndoable("Restored the note.") } }, size = BtnSize.Sm, enabled = !saving)
                        }
                    }
                }
                if (leaving) {
                    Spacer(Modifier.height(12.dp))
                    T("Your changes are not saved.", Type.name, c.ink)
                    ButtonRow {
                        Btn("Keep editing", { leaving = false }, size = BtnSize.Sm)
                        DangerBtn("Discard changes", "Discard them?", { ctx.nav.pop() }, size = BtnSize.Sm)
                    }
                }
                error?.let {
                    Spacer(Modifier.height(12.dp))
                    ErrorText(it)
                }
                for (field in fields) {
                    val parts = draft.edits[field.key].orEmpty()
                    // An archived note is read-only: an empty optional field shows nothing.
                    if (archived && !field.required && parts.all { it.text.isBlank() }) continue
                    parts.forEachIndexed { i, part ->
                        val label = field.label + if (parts.size > 1) " · part ${i + 1}" else ""
                        Spacer(Modifier.height(20.dp))
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            T(label, Type.name, c.ink, Modifier.weight(1f))
                            if (!field.required && !archived) T("Optional", Type.meta, c.ink3)
                            if (!archived) {
                                if (field.key == "text" && type == "cloze") {
                                    Btn("Make cloze", {
                                        wrap("text", i, "<span data-cloze=\"${nextClozeId(parts.map { it.text })}\">", "Select the words to hide first.")
                                    }, size = BtnSize.Sm)
                                }
                                Picker(Colors.map { it to it }, null, { color ->
                                    if (color != null) wrap(field.key, i, "<span style=\"color: $color\">", "Select the words to color first.")
                                }, "Color for $label", button = "Color")
                            }
                        }
                        if (i == 0) field.hint?.let { T(it, Type.small, c.ink3) }
                        Spacer(Modifier.height(6.dp))
                        TextArea(part, { v -> draft.edits[field.key] = parts.toMutableList().also { it[i] = v } }, label, readOnly = archived)
                    }
                }
                val typed = draft.typed
                if (typed != null && !(archived && typed.isBlank())) {
                    Spacer(Modifier.height(20.dp))
                    EditorLabel("Typed answer", optional = !archived, hint = "You type this before the reveal on the forward card")
                    Field(typed, { if (!archived) draft.typed = it }, "Typed answer", Modifier.fillMaxWidth())
                }
                if (!(archived && draft.tags.isBlank())) {
                    Spacer(Modifier.height(20.dp))
                    EditorLabel("Tags", optional = !archived, hint = "Separated by spaces. Use / for levels, such as jlpt/n5")
                    Field(draft.tags, { if (!archived) draft.tags = it }, "Tags", Modifier.fillMaxWidth(), mono = true)
                }
                if (!archived) {
                    Spacer(Modifier.height(8.dp))
                    T("Fields take plain text or simple HTML: <b>, <mark>, <ruby>, lists, tables and MathML. Inza rejects anything else and says how to fix it.", Type.small, c.ink3)
                    NoteCards(ctx, view.key, type.orEmpty())
                    SectionHeading("Archive or delete", "Archive keeps the note and the history of its cards, out of study, until you restore it. " +
                        "Delete keeps only the history of the cards you answered. A later import of the deck does not add a deleted note back without asking.")
                    ButtonRow {
                        Btn("Archive note", { run { core.archiveNote(view.key); ctx.notifyUndoable("Archived the note.") } }, enabled = !saving)
                        DangerBtn("Delete note", "Delete this note?", { run { core.deleteNote(view.key); ctx.notifyUndoable("Deleted the note."); ctx.nav.pop() } })
                    }
                }
                Spacer(Modifier.height(48.dp))
            }
        }
    }
}

@Composable
private fun EditorLabel(text: String, optional: Boolean, hint: String) {
    val c = LocalInzaColors.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        T(text, Type.name, c.ink, Modifier.weight(1f))
        if (optional) T("Optional", Type.meta, c.ink3)
    }
    T(hint, Type.small, c.ink3)
    Spacer(Modifier.height(6.dp))
}

/** The note's live cards, each with a switch: a suspended card is not studied. */
@Composable
private fun NoteCards(ctx: ScreenContext, key: String, type: String) {
    val cards by ctx.graph.core.observe(key) { noteCards(key).filter { it.status == RecordStatus.Live } }
    val live = cards.value.orEmpty()
    if (live.isEmpty()) return
    val scope = rememberCoroutineScope()
    var error by remember { mutableStateOf<UserError?>(null) }
    SectionHeading("Cards", "Suspended cards are not studied.")
    Panel {
        live.forEachIndexed { i, card ->
            if (i > 0) Divider()
            val name = variantName(type, card.variant)
            SettingRow(name, if (card.suspended) "Suspended" else "Active") {
                Switch(!card.suspended, { on ->
                    scope.launch {
                        error = try {
                            ctx.graph.core.suspendCards(listOf(card.id), !on)
                            null
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            e.toUserError()
                        }
                    }
                }, name)
            }
        }
    }
    error?.let { ErrorText(it, Modifier.padding(top = 8.dp)) }
}
