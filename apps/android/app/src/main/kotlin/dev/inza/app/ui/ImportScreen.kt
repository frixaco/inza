package dev.inza.app.ui

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import dev.inza.app.core.ImportChoicesState
import dev.inza.app.core.ImportPreview
import dev.inza.app.core.NoteUpdate
import dev.inza.app.core.userMessage
import dev.inza.app.core.valueText
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import dev.inza.ffi.PreparedPackage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private sealed interface ImportPhase {
    data object Reading : ImportPhase
    data class Preview(val pkg: PreparedPackage, val preview: ImportPreview, val choices: ImportChoicesState) : ImportPhase
    data object Applying : ImportPhase
    data class Failed(val message: String) : ImportPhase
}

/** Prepare → preview with the learner's choices → apply (DECK_DESIGN §11). */
@Composable
fun ImportScreen(services: Services, source: ImportSource, onDone: () -> Unit, onBack: () -> Unit) {
    val scope = rememberCoroutineScope()
    var phase by remember { mutableStateOf<ImportPhase>(ImportPhase.Reading) }
    LaunchedEffect(source) {
        phase = try {
            val bytes = withContext(Dispatchers.IO) {
                when (source) {
                    is ImportSource.Document -> services.context.contentResolver.openInputStream(source.uri)!!.use { it.readBytes() }
                    ImportSource.Sample -> services.context.assets.open("sample/kaishi.zip").use { it.readBytes() }
                }
            }
            val pkg = services.core.prepareZip(bytes)
            val choices = ImportChoicesState()
            ImportPhase.Preview(pkg, services.core.previewImport(pkg, choices), choices)
        } catch (e: Exception) {
            ImportPhase.Failed(e.userMessage())
        }
    }
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxSize().testTag("import")) {
        TopBar("Import", onBack)
        when (val p = phase) {
            ImportPhase.Reading -> Centered { T("Reading the package…", Type.body, c.ink2) }
            ImportPhase.Applying -> Centered { T("Importing…", Type.body, c.ink2) }
            is ImportPhase.Failed -> Centered {
                T("Nothing was imported.", Type.heading, c.ink)
                Spacer(Modifier.height(8.dp))
                T(p.message, Type.small, c.againInk)
                Spacer(Modifier.height(16.dp))
                Btn("Back", onBack)
            }
            is ImportPhase.Preview -> ImportPreviewContent(
                p.preview,
                p.choices,
                onChoices = { next ->
                    scope.launch {
                        phase = try {
                            p.copy(preview = services.core.previewImport(p.pkg, next), choices = next)
                        } catch (e: Exception) {
                            ImportPhase.Failed(e.userMessage())
                        }
                    }
                },
                onApply = {
                    scope.launch {
                        phase = ImportPhase.Applying
                        try {
                            services.core.applyImport(p.pkg, p.choices)
                            services.notice = "Imported ${p.preview.title}."
                            services.changed()
                            onDone()
                        } catch (e: Exception) {
                            phase = ImportPhase.Failed(e.userMessage())
                        }
                    }
                },
            )
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ImportPreviewContent(preview: ImportPreview, choices: ImportChoicesState, onChoices: (ImportChoicesState) -> Unit, onApply: () -> Unit) {
    val c = LocalInzaColors.current
    val target = preview.target
    val updating = target.mode == "update"
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Centered {
            T(preview.title, Type.title, c.ink)
            T(preview.packageId, Type.meta, c.ink3)
            Spacer(Modifier.height(16.dp))

            // Deck matching.
            if (target.candidates.isNotEmpty()) {
                Panel {
                    SettingRow(
                        if (updating) "Update “${target.candidates.first().title}”" else "Import as a separate deck",
                        if (target.titleDiffers) "The titles differ: the decks may be unrelated." else "A deck with this ID is already in your account.",
                    )
                    Row(Modifier.padding(bottom = 12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Btn("Update this deck", { onChoices(choices.copy(target = "update", targetDeck = target.candidates.first().id)) }, size = BtnSize.Sm, selected = updating)
                        Btn("Separate deck", { onChoices(choices.copy(target = "separate")) }, size = BtnSize.Sm, selected = !updating)
                    }
                }
                Spacer(Modifier.height(16.dp))
            }

            // What changes.
            Panel {
                Stat("Notes", counted(preview.added.size to "added", preview.updated.size to "updated", preview.unchanged.size to "unchanged", preview.missing.size to "missing"))
                Divider()
                val cards = preview.cards
                Stat("Cards", counted(cards.new.size to "new", cards.kept.size to "kept", cards.restored.size to "restored", cards.archived.size to "archived", cards.deleted.size to "deleted"))
                val a = preview.assets
                if (a.added.size + a.replaced.size + a.removed.size > 0) {
                    Divider()
                    Stat(
                        "Media",
                        listOfNotNull(
                            a.added.takeIf { it.isNotEmpty() }?.let { "${it.size} added (${size(it.sumOf { x -> x.size })})" },
                            a.replaced.takeIf { it.isNotEmpty() }?.let { "${it.size} replaced (${size(it.sumOf { x -> x.size })})" },
                            a.removed.takeIf { it.isNotEmpty() }?.let { "${it.size} removed" },
                        ).joinToString(" · "),
                    )
                }
                if (preview.renames.isNotEmpty()) {
                    Divider()
                    Stat("Possible renames", preview.renames.joinToString { "${it.oldNote} → ${it.newNote}" })
                }
            }

            // Conflicts between learner edits and the package.
            val conflicted = (preview.updated + preview.learnerCreated).filter { it.conflicts.isNotEmpty() }
            if (conflicted.isNotEmpty()) {
                Section("Conflicts", "Your version is kept unless you choose the package version.") {
                    Btn("Keep all mine", { onChoices(choices.copy(conflicts = allConflicts(conflicted, "learner"))) }, kind = BtnKind.Ghost, size = BtnSize.Sm)
                    Btn("Take all from package", { onChoices(choices.copy(conflicts = allConflicts(conflicted, "package"))) }, kind = BtnKind.Ghost, size = BtnSize.Sm)
                }
                for (note in conflicted) for (conflict in note.conflicts) {
                    Spacer(Modifier.height(8.dp))
                    T("${note.noteId} · ${conflict.field}", Type.legend, c.ink3)
                    Spacer(Modifier.height(4.dp))
                    val pick = { side: String ->
                        val noteChoices = choices.conflicts[note.noteId].orEmpty() + (conflict.field to side)
                        onChoices(choices.copy(conflicts = choices.conflicts + (note.noteId to noteChoices)))
                    }
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp), maxItemsInEachRow = 2) {
                        Version("Yours", valueText(conflict.learner), conflict.chosen == "learner", Modifier.weight(1f)) { pick("learner") }
                        Version("Package", valueText(conflict.`package`), conflict.chosen == "package", Modifier.weight(1f)) { pick("package") }
                    }
                }
            }

            // Notes the package no longer has.
            val asked = preview.missing.filter { !it.remembered }
            if (asked.isNotEmpty()) {
                Section("Missing from the package", "Keep leaves a note and its cards as they are. Remove archives it; you can restore it later.") {
                    Btn("Keep all", { onChoices(choices.copy(missing = asked.associate { it.noteId to "keep" })) }, kind = BtnKind.Ghost, size = BtnSize.Sm)
                    Btn("Remove all", { onChoices(choices.copy(missing = asked.associate { it.noteId to "remove" })) }, kind = BtnKind.Ghost, size = BtnSize.Sm)
                }
                Panel {
                    asked.forEachIndexed { i, m ->
                        if (i > 0) Divider()
                        SettingRow(m.noteId, null) {
                            Btn("Keep", { onChoices(choices.copy(missing = choices.missing + (m.noteId to "keep"))) }, size = BtnSize.Sm, selected = m.choice == "keep")
                            Btn("Remove", { onChoices(choices.copy(missing = choices.missing + (m.noteId to "remove"))) }, size = BtnSize.Sm, selected = m.choice == "remove", kind = BtnKind.Danger)
                        }
                    }
                }
            }

            // Notes the learner deleted that the package has again.
            if (preview.deleted.isNotEmpty()) {
                Section("You deleted these notes", "They stay deleted unless you restore them.") {}
                Panel {
                    preview.deleted.forEachIndexed { i, id ->
                        if (i > 0) Divider()
                        val on = id in choices.restoreDeleted
                        SettingRow(id, null) {
                            Switch(on, { onChoices(choices.copy(restoreDeleted = if (it) choices.restoreDeleted + id else choices.restoreDeleted - id)) }, "Restore $id")
                        }
                    }
                }
            }

            Spacer(Modifier.height(24.dp))
            val label = if (updating) "Update deck" else "Import ${preview.added.size} notes"
            Btn(label, onApply, Modifier.fillMaxWidth().testTag("apply"), kind = BtnKind.Solid, size = BtnSize.Lg)
            Spacer(Modifier.height(32.dp))
        }
    }
}

private fun allConflicts(notes: List<NoteUpdate>, side: String) =
    notes.associate { n -> n.noteId to n.conflicts.associate { it.field to side } }

@Composable
private fun Stat(name: String, value: String) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        T(name, Type.legend, c.ink3)
        T(value, Type.body, c.ink)
    }
}

@Composable
private fun Section(title: String, hint: String, actions: @Composable () -> Unit) {
    val c = LocalInzaColors.current
    Spacer(Modifier.height(24.dp))
    T(title, Type.heading, c.ink)
    T(hint, Type.small, c.ink3)
    Row(Modifier.padding(vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) { actions() }
}

/** One side of a conflict; the chosen side has an ink border. */
@Composable
fun Version(label: String, text: String, chosen: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Column(
        modifier
            .border(if (chosen) 2.dp else 1.dp, if (chosen) c.ink else c.line, shape)
            .clickable(role = Role.RadioButton, onClick = onClick)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            T(label, Type.legend, if (chosen) c.ink else c.ink3)
            if (chosen) {
                Spacer(Modifier.width(8.dp))
                Badge("Chosen")
            }
        }
        T(text, Type.body, c.ink)
    }
}

/** "6 added · 1 updated", leaving out zeros; "No changes" when all are zero. */
private fun counted(vararg parts: Pair<Int, String>): String =
    parts.filter { it.first > 0 }.joinToString(" · ") { "${it.first} ${it.second}" }.ifEmpty { "No changes" }

private fun size(bytes: Long): String = when {
    bytes < 1024 -> "$bytes B"
    bytes < 1024 * 1024 -> "%.1f KB".format(bytes / 1024.0)
    else -> "%.1f MB".format(bytes / (1024.0 * 1024))
}
