package dev.inza.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.inza.app.core.Conflict
import dev.inza.app.core.ConflictField
import dev.inza.app.core.ConflictKind
import dev.inza.app.core.FieldChoice
import dev.inza.app.core.SyncIssues
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.SectionHeading
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.TextArea
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * What sync could not settle by itself (SYNC_DESIGN §6.2, §9.5): conflicts,
 * shown side by side with a choice per field, and changes the server
 * rejected.
 */
@Composable
fun IssuesScreen(ctx: ScreenContext) {
    val loaded by ctx.graph.core.observe { issues() }
    Screen("Sync issues", ctx.nav::pop, "issues") {
        val issues = loaded.value
        when {
            issues == null -> LoadPlaceholder(loaded)
            issues.conflicts.isEmpty() && issues.rejected.isEmpty() -> EmptyState("No sync issues", "Every change on this device and the server agrees.")
            else -> IssuesContent(issues) { conflict, choices, restore ->
                ctx.graph.core.resolveConflict(conflict, choices, restore)
                ctx.notify("Resolved.")
            }
        }
    }
}

@Composable
fun IssuesContent(issues: SyncIssues, resolve: suspend (Conflict, Map<Int, FieldChoice>, Boolean) -> Unit) {
    val c = LocalInzaColors.current
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Centered {
                Spacer(Modifier.height(8.dp))
                T(
                    "When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here. " +
                        "Nothing is overwritten until you choose. Open conflicts do not block study or sync.",
                    Type.small,
                    c.ink3,
                )
            }
        }
        items(issues.conflicts, key = { it.id }) { conflict ->
            Centered(Modifier.padding(top = 16.dp)) { ConflictCard(conflict, resolve) }
        }
        if (issues.rejected.isNotEmpty()) {
            item {
                Centered {
                    SectionHeading("Rejected changes", "The server kept its value: these changes broke a rule, so they were not applied anywhere.")
                    Panel {
                        issues.rejected.forEachIndexed { i, r ->
                            if (i > 0) Divider()
                            Row(Modifier.padding(vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                                T(r.reason.ifBlank { "The server gave no reason." }, Type.body, c.ink, Modifier.weight(1f))
                                T("#${r.seq}", Type.mono, c.ink3)
                            }
                        }
                    }
                }
            }
        }
        item { Spacer(Modifier.height(48.dp)) }
    }
}

/** `answer` → `Answer`, `masks/acl` → `Mask acl`. */
private fun fieldName(name: String): String =
    if (name.startsWith("masks/")) "Mask ${name.removePrefix("masks/")}" else name.replace('_', ' ').replaceFirstChar { it.uppercaseChar() }

/**
 * The HTML of a content value with at most one part that holds only HTML,
 * so it can be written as text; null for media, labels, or several parts
 * (those are edited in the note editor afterwards).
 */
private fun editableHtml(value: JsonElement): String? = when (value) {
    JsonNull -> ""
    is JsonPrimitive -> value.content.takeIf { value.isString }
    is JsonArray -> when {
        value.isEmpty() -> ""
        value.size > 1 -> null
        else -> (value[0] as? JsonObject)?.takeIf { it.keys == setOf("html") }?.let { (it["html"] as? JsonPrimitive)?.content }
    }
    else -> null
}

/** The learner's pick for one field; [Pick.Value] uses the text written for it. */
private enum class Pick { Current, Proposed, Value }

@Composable
private fun ConflictCard(conflict: Conflict, resolve: suspend (Conflict, Map<Int, FieldChoice>, Boolean) -> Unit) {
    val c = LocalInzaColors.current
    val scope = rememberCoroutineScope()
    val deleted = conflict.kind == ConflictKind.EditOnDeleted || conflict.kind == ConflictKind.StaleDelete
    // A restore brings the edit back, so on a deleted record the edit is the default (SYNC §6.3).
    val picks = remember(conflict.id) { mutableStateMapOf<Int, Pick>().apply { if (deleted) conflict.fields.forEach { put(it.fieldId, Pick.Proposed) } } }
    val written = remember(conflict.id) { mutableStateMapOf<Int, String>() }
    var error by remember(conflict.id) { mutableStateOf<UserError?>(null) }
    var busy by remember(conflict.id) { mutableStateOf(false) }
    val all = conflict.fields.all { it.fieldId in picks }

    fun submit(restore: Boolean) {
        val choices = conflict.fields.associate { f ->
            f.fieldId to when (picks[f.fieldId] ?: Pick.Current) {
                Pick.Current -> FieldChoice.Current
                Pick.Proposed -> FieldChoice.Proposed
                Pick.Value -> {
                    val text = (written[f.fieldId] ?: editableHtml(f.current).orEmpty()).trim()
                    FieldChoice.Value(if (text.isEmpty()) JsonNull else buildJsonArray { add(buildJsonObject { put("html", text) }) })
                }
            }
        }
        busy = true
        scope.launch {
            try {
                resolve(conflict, choices, restore)
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            } finally {
                busy = false
            }
        }
    }

    Panel {
        Column(Modifier.padding(vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                T(
                    when (conflict.kind) {
                        ConflictKind.Field -> "Edited on two devices"
                        ConflictKind.WholeRecord -> "Whole ${conflict.recordType} changed on two devices"
                        ConflictKind.EditOnDeleted -> "Deleted on one device, edited on another"
                        ConflictKind.StaleDelete -> "Deleted after an edit on another device"
                    },
                    Type.name,
                    c.ink,
                    Modifier.weight(1f, fill = false),
                )
                Badge(conflict.recordType)
            }
            T(conflict.recordId, Type.mono, c.ink3)
            for (field in conflict.fields) {
                FieldVersions(conflict, field, picks[field.fieldId], written[field.fieldId], { picks[field.fieldId] = it }) { written[field.fieldId] = it }
            }
            error?.let { ErrorText(it) }
            ButtonRow {
                if (deleted) {
                    Btn("Keep deleted", { submit(restore = false) }, size = BtnSize.Sm, enabled = !busy)
                    Btn("Restore with the edit", { submit(restore = true) }, size = BtnSize.Sm, enabled = !busy && all)
                } else {
                    Btn("Keep chosen versions", { submit(restore = false) }, size = BtnSize.Sm, enabled = !busy && all)
                }
            }
            if (!all) T("Choose a version of each field.", Type.meta, c.ink3)
        }
    }
}

/** One field: the kept version, the other one, and for a note's text a new value (SYNC §6.2). */
@Composable
private fun FieldVersions(conflict: Conflict, field: ConflictField, pick: Pick?, written: String?, onPick: (Pick) -> Unit, onWrite: (String) -> Unit) {
    val c = LocalInzaColors.current
    val own = if (conflict.recordType == "note") editableHtml(field.current) else null
    val writable = own != null && editableHtml(field.proposed) != null
    T(fieldName(field.name), Type.name, c.ink)
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Version("Kept · synced first", contentText(field.current), pick == Pick.Current, Modifier.weight(1f)) { onPick(Pick.Current) }
        Version("Not kept · synced later", contentText(field.proposed), pick == Pick.Proposed, Modifier.weight(1f)) { onPick(Pick.Proposed) }
    }
    if (writable) {
        Version("New value", null, pick == Pick.Value, Modifier.fillMaxWidth(), {
            TextArea(written ?: own.orEmpty(), { onWrite(it); onPick(Pick.Value) }, "New value for ${fieldName(field.name)}", mono = true)
        }) { onPick(Pick.Value) }
    }
}
