package dev.inza.app.ui

import android.content.Context
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import dev.inza.app.core.FieldConflict
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.ImportPreview
import dev.inza.app.core.MissingChoice
import dev.inza.app.core.NoteUpdate
import dev.inza.app.core.Pick
import dev.inza.app.core.TargetChoice
import dev.inza.app.core.TargetMode
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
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
import dev.inza.app.ui.components.Segmented
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import dev.inza.ffi.PreparedPackage
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File

/** One change of the learner's import choices, applied to the latest choices. */
typealias ChoiceChange = ImportChoices.() -> ImportChoices

private sealed interface ImportPhase {
    data object Reading : ImportPhase
    data class Preview(val pkg: PreparedPackage, val preview: ImportPreview, val choices: ImportChoices) : ImportPhase
    data class Applying(val title: String) : ImportPhase
    data class Failed(val error: UserError) : ImportPhase
}

/**
 * Copies the package to a private file, so the core reads it from disk
 * instead of from one large byte array, and so a picked document stays
 * readable after the picker's grant ends.
 */
private suspend fun stage(context: Context, source: ImportSource, into: File): File = withContext(Dispatchers.IO) {
    // Copies a killed process left behind (a package can be hundreds of MB).
    into.parentFile?.listFiles()?.forEach { it.delete() }
    into.parentFile?.mkdirs()
    val input = when (source) {
        is ImportSource.Document -> context.contentResolver.openInputStream(source.uri) ?: error("The file could not be opened.")
        ImportSource.Sample -> context.assets.open("sample/kaishi.zip")
    }
    input.use { from -> into.outputStream().use { from.copyTo(it) } }
    into
}

/** The import's phase; on the navigation stack, so a recreated activity keeps it (an apply in progress, the choices). */
private class ImportState {
    var phase by mutableStateOf<ImportPhase>(ImportPhase.Reading)
}

/** Reads a package, previews it with the learner's choices, then applies it (DECK_DESIGN §11). */
@Composable
fun ImportScreen(ctx: ScreenContext, source: ImportSource) {
    val core = ctx.graph.core
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val state = ctx.nav.retain("import") { ImportState() }
    var phase by state::phase
    LaunchedEffect(source) {
        if (phase != ImportPhase.Reading) return@LaunchedEffect
        val staged = File(context.cacheDir, "import/${System.nanoTime()}.zip")
        phase = try {
            // The core reads the whole package into memory: the copy can go at once.
            val pkg = try {
                core.prepareImport(stage(context, source, staged).absolutePath)
            } finally {
                staged.delete()
            }
            val choices = ImportChoices()
            ImportPhase.Preview(pkg, core.previewImport(pkg, choices), choices)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            ImportPhase.Failed(e.toUserError())
        }
    }
    Screen("Import", ctx.nav::pop, "import") {
        when (val p = phase) {
            ImportPhase.Reading -> EmptyState("Reading the package…")
            is ImportPhase.Applying -> EmptyState("Importing ${p.title}…")
            is ImportPhase.Failed -> FailedContent(p.error, ctx.nav::pop)
            is ImportPhase.Preview -> ImportPreviewContent(
                p.preview,
                p.choices,
                onChoices = { change ->
                    // Each change applies to the latest choices at once, so two quick
                    // taps both count, even before the first one's preview is back.
                    val current = phase as? ImportPhase.Preview
                    if (current != null) {
                        val next = current.choices.change()
                        phase = current.copy(choices = next)
                        scope.launch {
                            try {
                                val preview = core.previewImport(current.pkg, next)
                                // A later change overtook this one: its own preview follows.
                                val now = phase as? ImportPhase.Preview
                                if (now?.choices == next) phase = now.copy(preview = preview)
                            } catch (e: CancellationException) {
                                throw e
                            } catch (e: Exception) {
                                phase = ImportPhase.Failed(e.toUserError())
                            }
                        }
                    }
                },
                onApply = {
                    // The latest choices, even when their preview is not back yet.
                    val choices = (phase as? ImportPhase.Preview)?.choices ?: p.choices
                    // In the graph's scope: the apply and its end outlive a recreated activity.
                    ctx.graph.scope.launch {
                        phase = ImportPhase.Applying(p.preview.title)
                        try {
                            core.applyImport(p.pkg, choices)
                            ctx.notify("Imported ${p.preview.title}.")
                            ctx.nav.pop()
                        } catch (e: CancellationException) {
                            throw e
                        } catch (e: Exception) {
                            phase = ImportPhase.Failed(e.toUserError())
                        }
                    }
                },
            )
        }
    }
}

@Composable
private fun FailedContent(error: UserError, onBack: () -> Unit) {
    val c = LocalInzaColors.current
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Centered {
                Spacer(Modifier.height(16.dp))
                T("Nothing was imported", Type.title, c.ink)
                Spacer(Modifier.height(4.dp))
                if (error.problems.isNotEmpty()) T("The package breaks ${count(error.problems.size, "rule")} of the deck format.", Type.body, c.ink2)
                Spacer(Modifier.height(16.dp))
                ErrorText(error)
                Spacer(Modifier.height(24.dp))
                Btn("Back", onBack)
                Spacer(Modifier.height(32.dp))
            }
        }
    }
}

@Composable
fun ImportPreviewContent(preview: ImportPreview, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit, onApply: () -> Unit) {
    val c = LocalInzaColors.current
    val target = preview.target
    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Centered {
                Spacer(Modifier.height(8.dp))
                T(preview.title, Type.title, c.ink)
                T(preview.packageId, Type.mono, c.ink3)
                TargetSection(preview, choices, onChoices)
                SummarySection(preview)
            }
        }
        conflictSection(preview.conflicted, choices, onChoices)
        typeChangeSection(preview.updated.filter { it.typeChange != null })
        renameSection(preview, choices, onChoices)
        missingSection(preview, choices, onChoices)
        deletedSection(preview.deleted, choices, onChoices)
        val invalid = preview.updated.filter { it.mergeInvalid }
        if (invalid.isNotEmpty()) {
            item {
                Centered {
                    SectionHeading("Kept as they are", "Merging the package into these notes would break the deck format, so your version stays.")
                    T(invalid.joinToString(", ") { it.noteId }, Type.mono, c.ink2)
                }
            }
        }
        item {
            Centered {
                Spacer(Modifier.height(28.dp))
                val label = when (target.mode) {
                    TargetMode.Update -> "Update ${target.candidates.firstOrNull { it.id == target.deckId }?.title ?: "deck"}"
                    else -> "Import " + count(preview.added.size, "note")
                }
                Btn(label, onApply, Modifier.fillMaxWidth().testTag("apply"), kind = BtnKind.Solid, size = BtnSize.Lg)
                Spacer(Modifier.height(32.dp))
            }
        }
    }
}

/** Where the package goes when this account already has a deck from it. */
@Composable
private fun TargetSection(preview: ImportPreview, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    val target = preview.target
    val stored = target.candidates.firstOrNull() ?: return
    SectionHeading("Deck", if (target.titleDiffers) "Your deck “${stored.title}” has another title. They may be unrelated." else "You already have this deck.")
    Panel {
        SettingRow(
            if (target.mode == TargetMode.Update) "Update “${stored.title}”" else "Import as a separate deck",
            if (target.mode == TargetMode.Update) "Your progress and edits stay; the package's changes are merged in." else "A second deck, with its own cards and progress.",
        )
        Segmented(
            listOf(TargetMode.Update to "Update", TargetMode.Separate to "Separate"),
            target.mode,
            { mode ->
                val choice = if (mode == TargetMode.Update) ImportChoices.Target(TargetChoice.Update, stored.id) else ImportChoices.Target(TargetChoice.Separate)
                onChoices { copy(target = choice) }
            },
            Modifier.padding(bottom = 12.dp),
        )
    }
}

@Composable
private fun SummarySection(preview: ImportPreview) {
    SectionHeading("What changes")
    Panel {
        Fact("Notes", counted(preview.added.size to "added", preview.changed.size to "updated", preview.unchanged.size to "unchanged", preview.missing.size to "missing from the package"))
        Divider()
        val cards = preview.cards
        Fact("Cards", counted(cards.new.size to "new", cards.kept.size to "kept", cards.restored.size to "restored", cards.archived.size to "archived", cards.deleted.size to "deleted"))
        val a = preview.assets
        if (a.added.size + a.replaced.size + a.removed.size > 0) {
            Divider()
            Fact(
                "Media",
                listOfNotNull(
                    a.added.takeIf { it.isNotEmpty() }?.let { "${number(it.size)} added (${sizeLabel(it.sumOf { x -> x.size })})" },
                    a.replaced.takeIf { it.isNotEmpty() }?.let { "${number(it.size)} replaced (${sizeLabel(it.sumOf { x -> x.size })})" },
                    a.removed.takeIf { it.isNotEmpty() }?.let { "${number(it.size)} removed" },
                ).joinToString(" · "),
            )
        }
        if (preview.deckFields.isNotEmpty()) {
            Divider()
            Fact("Deck details", "From the package: " + preview.deckFields.joinToString(", "))
        }
    }
}

/** Learner edits that the package also changed: one choice per field, side by side. */
private fun LazyListScope.conflictSection(notes: List<NoteUpdate>, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    if (notes.isEmpty()) return
    item {
        Centered {
            SectionHeading("Your edits and the package differ", "Your version stays unless you pick the package's.")
            ButtonRow {
                Btn("Keep all mine", { onChoices { pickAll(notes, Pick.Learner) } }, size = BtnSize.Sm)
                Btn("Take all from the package", { onChoices { pickAll(notes, Pick.Package) } }, size = BtnSize.Sm)
            }
        }
    }
    for (note in notes) {
        items(note.conflicts, key = { "conflict:${note.noteId}:${it.field}" }) { conflict ->
            Centered(Modifier.padding(top = 12.dp)) {
                ConflictChoice(note.noteId, conflict) { pick -> onChoices { pick(note.noteId, conflict.field, pick) } }
            }
        }
    }
}

@Composable
private fun ConflictChoice(noteId: String, conflict: FieldConflict, onPick: (Pick) -> Unit) {
    val c = LocalInzaColors.current
    val field = if (conflict.field == "*") "whole note" else conflict.field
    T("$noteId · $field", Type.mono, c.ink3)
    Spacer(Modifier.height(6.dp))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Version("Yours", jsonText(conflict.learner), conflict.chosen == Pick.Learner, Modifier.weight(1f)) { onPick(Pick.Learner) }
        Version("Package", jsonText(conflict.`package`), conflict.chosen == Pick.Package, Modifier.weight(1f)) { onPick(Pick.Package) }
    }
}

private fun LazyListScope.typeChangeSection(notes: List<NoteUpdate>) {
    if (notes.isEmpty()) return
    item {
        Centered {
            val c = LocalInzaColors.current
            SectionHeading("Note types change", "Cards move to the new type's cards with their progress. Cards with no match are archived.")
            Panel {
                notes.forEachIndexed { i, note ->
                    val change = note.typeChange ?: return@forEachIndexed
                    if (i > 0) Divider()
                    Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        T(note.noteId, Type.name, c.ink)
                        T("${change.from} → ${change.to}", Type.small, c.ink2)
                        if (change.mapping.isNotEmpty()) T(change.mapping.entries.joinToString("  ") { "${it.key} → ${it.value}" }, Type.mono, c.ink3)
                    }
                }
            }
        }
    }
}

private fun LazyListScope.renameSection(preview: ImportPreview, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    if (preview.renames.isEmpty()) return
    item {
        Centered {
            SectionHeading("Possible renames", "A note left the package and a similar one came in. As a rename, the new note keeps the old one's progress.")
            Panel {
                preview.renames.forEachIndexed { i, r ->
                    if (i > 0) Divider()
                    SettingRow("${r.oldNote} → ${r.newNote}", if (r.accepted) "Same note, renamed" else "Two different notes") {
                        Switch(r.accepted, { on ->
                            onChoices { copy(rejectedRenames = if (on) rejectedRenames - r.newNote else rejectedRenames + r.newNote) }
                        }, "Treat ${r.oldNote} → ${r.newNote} as a rename")
                    }
                }
            }
        }
    }
}

private fun LazyListScope.missingSection(preview: ImportPreview, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    val asked = preview.missing.filter { !it.remembered }
    if (asked.isEmpty()) return
    item {
        Centered {
            SectionHeading("Missing from the package", "Keep leaves a note and its cards as they are. Remove archives it with its history.")
            ButtonRow {
                Btn("Keep all", { onChoices { copy(missing = asked.associate { it.noteId to MissingChoice.Keep }) } }, size = BtnSize.Sm)
                Btn("Remove all", { onChoices { copy(missing = asked.associate { it.noteId to MissingChoice.Remove }) } }, size = BtnSize.Sm)
            }
        }
    }
    items(asked, key = { "missing:${it.noteId}" }) { m ->
        Centered {
            SettingRow(m.noteId) {
                Segmented(
                    listOf(MissingChoice.Keep to "Keep", MissingChoice.Remove to "Remove"),
                    m.choice,
                    { pick -> onChoices { copy(missing = missing + (m.noteId to pick)) } },
                )
            }
        }
    }
}

private fun LazyListScope.deletedSection(deleted: List<String>, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    if (deleted.isEmpty()) return
    item {
        Centered { SectionHeading("Notes you deleted", "The package has them again. They stay deleted unless you restore them.") }
    }
    items(deleted, key = { "deleted:$it" }) { id ->
        Centered {
            val on = id in choices.restoreDeleted
            SettingRow(id, if (on) "Restored" else "Stays deleted") {
                Switch(on, { restore -> onChoices { copy(restoreDeleted = if (restore) restoreDeleted + id else restoreDeleted - id) } }, "Restore $id")
            }
        }
    }
}

@Composable
private fun Fact(name: String, value: String) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        T(name, Type.legend, c.ink3)
        T(value, Type.body, c.ink)
    }
}

/** One side of a conflict, side by side with the other. The chosen side has an ink edge. */
@Composable
fun Version(label: String, text: String, chosen: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Column(
        modifier
            .border(if (chosen) 2.dp else 1.dp, if (chosen) c.ink else c.line, shape)
            .selectable(chosen, role = Role.RadioButton, onClick = onClick)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        T(label, Type.legend, if (chosen) c.ink else c.ink3, maxLines = 1)
        T(text, Type.body, if (chosen) c.ink else c.ink2, maxLines = 12)
    }
}

/** `6 added · 1 updated`, leaving out zeros; `No changes` when all are zero. */
private fun counted(vararg parts: Pair<Int, String>): String =
    parts.filter { it.first > 0 }.joinToString(" · ") { "${number(it.first)} ${it.second}" }.ifEmpty { "No changes" }
