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
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.inza.app.core.Conflict
import dev.inza.app.core.ConflictKind
import dev.inza.app.core.ConflictSide
import dev.inza.app.core.Rejection
import dev.inza.app.core.SyncIssues
import dev.inza.app.core.userMessage
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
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
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.launch

/**
 * What sync could not settle by itself (SYNC_DESIGN §6.2): conflicts, shown
 * side by side with a choice per field, and changes the server refused.
 */
@Composable
fun IssuesScreen(ctx: ScreenContext) {
    val loaded by ctx.graph.core.observe { issues() }
    Screen("Sync issues", ctx.nav::pop, "issues") {
        val issues = loaded.value
        when {
            issues == null && loaded.error != null -> Centered { ErrorText(loaded.error!!) }
            issues == null -> EmptyState("Loading…")
            issues.conflicts.isEmpty() && issues.rejected.isEmpty() -> EmptyState("No sync issues", "Every change on this device and the server agrees.")
            else -> IssuesContent(issues) { conflict, choices, restore ->
                ctx.graph.core.resolveConflict(conflict, choices, restore)
                ctx.notify("Resolved.")
            }
        }
    }
}

@Composable
fun IssuesContent(issues: SyncIssues, resolve: suspend (Conflict, Map<Int, ConflictSide>, Boolean) -> Unit) {
    val c = LocalInzaColors.current
    LazyColumn(Modifier.fillMaxSize()) {
        if (issues.conflicts.isNotEmpty()) {
            item {
                Centered {
                    SectionHeading("Conflicts", "Two devices changed the same thing. The server kept one version; pick what stays, field by field.")
                }
            }
            items(issues.conflicts, key = { it.id }) { conflict ->
                Centered(Modifier.padding(bottom = 16.dp)) { ConflictCard(conflict, resolve) }
            }
        }
        if (issues.rejected.isNotEmpty()) {
            item {
                Centered {
                    SectionHeading("Refused by the server", "These changes broke a rule on the server, so they were not applied anywhere.")
                    Panel {
                        issues.rejected.forEachIndexed { i, r ->
                            if (i > 0) Divider()
                            Rejected(r)
                        }
                    }
                }
            }
        }
        item { Spacer(Modifier.height(48.dp)) }
    }
}

@Composable
private fun ConflictCard(conflict: Conflict, resolve: suspend (Conflict, Map<Int, ConflictSide>, Boolean) -> Unit) {
    val c = LocalInzaColors.current
    val scope = rememberCoroutineScope()
    val choices = remember(conflict.id) { mutableStateMapOf<Int, ConflictSide>() }
    var error by remember(conflict.id) { mutableStateOf<String?>(null) }
    fun submit(restore: Boolean) {
        scope.launch {
            try {
                resolve(conflict, choices.toMap(), restore)
            } catch (e: Exception) {
                error = e.userMessage()
            }
        }
    }
    Panel {
        Column(Modifier.padding(vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            T("${conflict.recordType} · ${conflict.recordId}", Type.mono, c.ink3)
            T(
                when (conflict.kind) {
                    ConflictKind.Field -> "Both devices changed these fields."
                    ConflictKind.WholeRecord -> "Both devices replaced this ${conflict.recordType}."
                    ConflictKind.EditOnDeleted -> "One device deleted this ${conflict.recordType} while another edited it."
                    ConflictKind.StaleDelete -> "This ${conflict.recordType} was deleted after an edit the deleting device had not seen."
                },
                Type.body,
                c.ink,
            )
            for (field in conflict.fields) {
                val side = choices[field.fieldId] ?: ConflictSide.Current
                T(field.name, Type.legend, c.ink3)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Version("On the server", jsonText(field.current), side == ConflictSide.Current, Modifier.weight(1f)) { choices[field.fieldId] = ConflictSide.Current }
                    Version("Other device", jsonText(field.proposed), side == ConflictSide.Proposed, Modifier.weight(1f)) { choices[field.fieldId] = ConflictSide.Proposed }
                }
            }
            error?.let { T(it, Type.small, c.againInk) }
            ButtonRow {
                when (conflict.kind) {
                    ConflictKind.EditOnDeleted, ConflictKind.StaleDelete -> {
                        Btn("Keep it deleted", { submit(restore = false) }, size = BtnSize.Sm)
                        Btn("Restore with these fields", { submit(restore = true) }, size = BtnSize.Sm)
                    }
                    else -> Btn("Keep these", { submit(restore = false) }, kind = BtnKind.Default, size = BtnSize.Sm)
                }
            }
        }
    }
}

@Composable
private fun Rejected(r: Rejection) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        T(r.reason.ifBlank { "The server gave no reason." }, Type.body, c.ink)
    }
}
