package dev.inza.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import dev.inza.app.core.ConflictEntry
import dev.inza.app.core.userMessage
import dev.inza.app.core.valueText
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.launch

/**
 * Open sync conflicts side by side (SYNC_DESIGN §6.2): the value the server
 * kept and the value that came second. The learner keeps one.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ConflictsScreen(services: Services, onBack: () -> Unit) {
    val c = LocalInzaColors.current
    val scope = rememberCoroutineScope()
    var conflicts by remember { mutableStateOf<List<ConflictEntry>?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val picks = remember { mutableStateMapOf<String, String>() }
    LaunchedEffect(services.revision) {
        try {
            conflicts = services.core.conflicts()
        } catch (e: Exception) {
            error = e.userMessage()
        }
    }
    Column(Modifier.fillMaxSize().testTag("conflicts")) {
        TopBar("Conflicts", onBack)
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Centered {
                error?.let { T(it, Type.small, c.againInk) }
                val list = conflicts ?: return@Centered
                if (list.isEmpty()) {
                    Spacer(Modifier.height(16.dp))
                    T("No conflicts.", Type.title, c.ink)
                    T("Edits from your devices agree.", Type.body, c.ink2)
                }
                for (conflict in list) {
                    Spacer(Modifier.height(16.dp))
                    T(conflict.recordId, Type.heading, c.ink)
                    T(
                        when (conflict.kind) {
                            "edit_on_deleted" -> "Deleted on one device, edited on another"
                            "stale_delete" -> "Deleted on one device after an edit on another"
                            "whole_record" -> "The note type changed while it was edited"
                            else -> "Edited on two devices"
                        } + " · ${conflict.recordType}",
                        Type.small,
                        c.ink3,
                    )
                    val pick = picks[conflict.id] ?: "current"
                    for (field in conflict.fields) {
                        Spacer(Modifier.height(8.dp))
                        T(field.name, Type.legend, c.ink3)
                        Spacer(Modifier.height(4.dp))
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp), maxItemsInEachRow = 2) {
                            Version("Kept on the server", valueText(field.current), pick == "current", Modifier.weight(1f)) { picks[conflict.id] = "current" }
                            Version("Other device", valueText(field.proposed), pick == "proposed", Modifier.weight(1f)) { picks[conflict.id] = "proposed" }
                        }
                    }
                    Spacer(Modifier.height(8.dp))
                    Btn("Keep the chosen version", {
                        scope.launch {
                            try {
                                services.core.resolveConflict(conflict, pick)
                                services.changed()
                            } catch (e: Exception) {
                                error = e.userMessage()
                            }
                        }
                    })
                    Spacer(Modifier.height(8.dp))
                    Divider()
                }
                Spacer(Modifier.height(32.dp))
            }
        }
    }
}
