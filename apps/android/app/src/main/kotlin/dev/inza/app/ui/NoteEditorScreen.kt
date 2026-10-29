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
import androidx.compose.ui.Modifier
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
import dev.inza.app.ui.components.EmptyState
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

/** A content field the editor shows, with its name in the deck format (DECK_DESIGN §8). */
data class EditableField(val key: String, val label: String, val required: Boolean = false)

/** The content fields of each note type, in card order; `personal` ends every type. */
fun editableFields(type: String?): List<EditableField> = when (type) {
    "prompt_response" -> listOf(
        EditableField("prompt", "Prompt", required = true),
        EditableField("answer", "Answer", required = true),
        EditableField("hint", "Hint"),
        EditableField("reverse", "Reverse"),
    )
    "cloze" -> listOf(EditableField("text", "Text", required = true), EditableField("extra", "Extra"))
    "occlusion" -> listOf(EditableField("prompt", "Prompt"))
    else -> emptyList()
} + EditableField("personal", "Personal")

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

/** [note] with the edited fields and tags; every key the editor does not show stays as it was. */
fun editedNote(note: JsonObject, edits: Map<String, List<String>>, tags: String): JsonObject {
    val out = note.toMutableMap()
    for ((key, html) in edits) {
        val value = withContentHtml(note[key], html)
        if (value == null) out.remove(key) else out[key] = value
    }
    val tagList = tags.split(Regex("\\s+")).filter { it.isNotEmpty() }.distinct()
    if (tagList.isEmpty()) out.remove("tags") else out["tags"] = JsonArray(tagList.map(::JsonPrimitive))
    return JsonObject(out)
}

private fun tagsText(note: JsonObject): String =
    (note["tags"] as? JsonArray)?.joinToString(" ") { it.jsonPrimitive.content }.orEmpty()

/**
 * The editor's text. It lives on the navigation stack ([Nav.retain]), so an
 * unsaved edit outlives a recreated activity; and once loaded, a sync while
 * editing does not overwrite it.
 */
private class Draft {
    var note by mutableStateOf<NoteView?>(null)
    val edits = mutableStateMapOf<String, List<String>>()
    var tags by mutableStateOf("")
}

@Composable
fun NoteEditorScreen(ctx: ScreenContext, key: String) {
    val loaded by ctx.graph.core.observe(key) { note(key) }
    val draft = ctx.nav.retain("edit:$key") { Draft() }
    if (draft.note == null) {
        loaded.value?.let { view ->
            val type = view.note["type"]?.jsonPrimitive?.contentOrNull
            editableFields(type).forEach { draft.edits[it.key] = contentHtml(view.note[it.key]) }
            draft.tags = tagsText(view.note)
            draft.note = view
        }
    }
    val n = draft.note
    when {
        n != null -> NoteEditor(ctx, n, draft)
        loaded.error != null -> Screen("Edit note", ctx.nav::pop, "edit-note") { Centered { ErrorText(loaded.error!!) } }
        else -> Screen("Edit note", ctx.nav::pop, "edit-note") { EmptyState("Loading the note…") }
    }
}

@Composable
private fun NoteEditor(ctx: ScreenContext, view: NoteView, draft: Draft) {
    val c = LocalInzaColors.current
    val scope = rememberCoroutineScope()
    val type = view.note["type"]?.jsonPrimitive?.contentOrNull
    val fields = remember(view.key) { editableFields(type) }
    val edits = draft.edits
    var tags by draft::tags
    var error by remember { mutableStateOf<UserError?>(null) }
    var saving by remember { mutableStateOf(false) }
    val edited = editedNote(view.note, edits, tags)
    val dirty = edited != editedNote(view.note, fields.associate { it.key to contentHtml(view.note[it.key]) }, tagsText(view.note))
    var leaving by remember { mutableStateOf(false) }
    val leave = { if (dirty) leaving = true else ctx.nav.pop() }
    BackHandler(onBack = leave)

    fun save() {
        if (saving) return
        saving = true
        scope.launch {
            try {
                ctx.graph.core.editNote(view.key, edited)
                // The editor closes, so Undo runs in the app's scope.
                ctx.notify(Notice("Saved.", "Undo" to { ctx.graph.scope.launch { runCatching { ctx.graph.core.undo() } } }))
                ctx.nav.pop()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            } finally {
                saving = false
            }
        }
    }

    Screen("Edit note", leave, "edit-note", actions = {
        Btn("Save", ::save, kind = BtnKind.Solid, size = BtnSize.Sm, enabled = dirty && !saving)
    }) {
        Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState())) {
            Centered {
                T("${view.noteId} · ${type?.replace('_', ' ') ?: "note"}", Type.mono, c.ink3)
                if (view.imported) T("From a deck package. Your edits stay when the deck updates, unless you pick the package's version.", Type.small, c.ink3)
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
                    val html = edits[field.key].orEmpty()
                    Spacer(Modifier.height(20.dp))
                    T(field.label + if (field.required) "" else " · optional", Type.legend, c.ink3)
                    Spacer(Modifier.height(6.dp))
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        html.forEachIndexed { i, text ->
                            TextArea(text, { edits[field.key] = html.toMutableList().also { list -> list[i] = it } }, if (html.size > 1) "${field.label}, part ${i + 1}" else field.label)
                        }
                    }
                }
                Spacer(Modifier.height(20.dp))
                T("Tags · separated by spaces", Type.legend, c.ink3)
                Spacer(Modifier.height(6.dp))
                Field(tags, { tags = it }, "jlpt/n5 verb", Modifier.fillMaxWidth(), mono = true)
                Spacer(Modifier.height(8.dp))
                T("Fields take safe HTML, such as <b>, <ruby>, and <span data-cloze=\"c1\">. Media, labels, and masks keep their values.", Type.small, c.ink3)
                Spacer(Modifier.height(48.dp))
            }
        }
    }
}
