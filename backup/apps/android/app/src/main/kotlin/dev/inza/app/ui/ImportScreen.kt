package dev.inza.app.ui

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
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import dev.inza.app.core.Core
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
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Picker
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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.io.InputStream

/** One change of the learner's import choices, applied to the latest choices. */
typealias ChoiceChange = ImportChoices.() -> ImportChoices

sealed interface ImportPhase {
    data object Reading : ImportPhase
    data class Preview(val preview: ImportPreview, val choices: ImportChoices) : ImportPhase
    data class Applying(val title: String) : ImportPhase
    data object Done : ImportPhase
    data class Failed(val error: UserError) : ImportPhase
}

/**
 * One import (DECK_DESIGN §11): reads a package, previews it under the
 * learner's choices, and applies it. It lives on the navigation stack, so a
 * recreated activity keeps the phase, the choices, and an apply in
 * progress; [Nav] closes it when its route leaves.
 *
 * The package is copied to a private file first, so a picked document
 * stays readable after the picker's grant ends. The core reads the assets
 * from that file again when it applies, so the file stays until the import
 * ends. All state changes run on the main thread.
 */
@Stable
class ImportModel(
    private val core: Core,
    /** Lives longer than the screen: the apply runs here and finishes when the learner leaves. */
    private val appScope: CoroutineScope,
    private val dir: File,
    open: () -> InputStream,
) : AutoCloseable {
    var phase by mutableStateOf<ImportPhase>(ImportPhase.Reading)
        private set

    /** Reading and previews; they end with the screen. */
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val file = File(dir, "${System.nanoTime()}.zip")
    private var pkg: PreparedPackage? = null
    private var applying = false
    private var closed = false

    init {
        scope.launch {
            phase = failsAs {
                val pkg = withContext(Dispatchers.IO) {
                    // Copies that a killed process left behind (a package can be hundreds of MB).
                    dir.listFiles()?.forEach { it.delete() }
                    dir.mkdirs()
                    open().use { from -> file.outputStream().use { from.copyTo(it) } }
                    core.prepareImport(file.absolutePath)
                }.also { pkg = it }
                val choices = ImportChoices()
                ImportPhase.Preview(core.previewImport(pkg, choices), choices)
            }
        }
    }

    private suspend fun failsAs(block: suspend () -> ImportPhase): ImportPhase = try {
        block()
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        ImportPhase.Failed(e.toUserError())
    }

    /**
     * Applies [change] to the latest choices at once, so two quick taps both
     * count even before the first one's preview is back, then previews them.
     */
    fun choose(change: ChoiceChange) {
        val current = phase as? ImportPhase.Preview ?: return
        val pkg = pkg ?: return
        val next = current.choices.change()
        phase = current.copy(choices = next)
        scope.launch {
            val preview = failsAs { ImportPhase.Preview(core.previewImport(pkg, next), next) }
            // A later change overtook this one: its own preview follows.
            val now = phase as? ImportPhase.Preview ?: return@launch
            if (preview is ImportPhase.Failed) phase = preview else if (now.choices == next) phase = preview
        }
    }

    /** Applies the import under the latest choices, even when their preview is not back yet, then runs [done]. */
    fun apply(done: (title: String) -> Unit) {
        val current = phase as? ImportPhase.Preview ?: return
        val pkg = pkg ?: return
        val title = current.preview.title
        phase = ImportPhase.Applying(title)
        applying = true
        appScope.launch {
            phase = failsAs {
                core.applyImport(pkg, current.choices)
                ImportPhase.Done
            }
            applying = false
            if (closed) release()
            if (phase == ImportPhase.Done) done(title)
        }
    }

    /** The route left: stops reading and previews; the staged file goes once an apply in progress ends. */
    override fun close() {
        closed = true
        scope.cancel()
        if (!applying) release()
    }

    private fun release() {
        pkg?.destroy()
        pkg = null
        appScope.launch(Dispatchers.IO) { file.delete() }
    }
}

/** Reads a package, previews it with the learner's choices, then applies it (DECK_DESIGN §11). */
@Composable
fun ImportScreen(ctx: ScreenContext, source: ImportSource) {
    val graph = ctx.graph
    val app = LocalContext.current.applicationContext
    val model = ctx.nav.retain("import") {
        ImportModel(graph.core, graph.scope, File(app.cacheDir, "import")) {
            when (source) {
                is ImportSource.Document -> app.contentResolver.openInputStream(source.uri) ?: error("The file could not be opened.")
                ImportSource.Sample -> app.assets.open("sample/kaishi.zip")
            }
        }
    }
    Screen("Import", ctx.nav::pop, "import") {
        when (val p = model.phase) {
            ImportPhase.Reading -> EmptyState("Reading the package…")
            is ImportPhase.Applying -> EmptyState("Importing ${p.title}…")
            ImportPhase.Done -> {}
            is ImportPhase.Failed -> FailedContent(p.error, ctx.nav::pop)
            is ImportPhase.Preview -> ImportPreviewContent(p.preview, p.choices, model::choose) {
                model.apply { title ->
                    ctx.notify("Imported $title.")
                    // The learner may have gone back meanwhile.
                    if (ctx.nav.top is Route.Import) ctx.nav.pop()
                }
            }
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
    LazyColumn(Modifier.fillMaxSize().testTag("import-list")) {
        item {
            Centered {
                Spacer(Modifier.height(8.dp))
                T(preview.title, Type.title, c.ink)
                T(preview.packageId, Type.mono, c.ink3)
                TargetSection(preview, choices, onChoices)
                SummarySection(preview)
            }
        }
        deckConflictSection(preview.deckConflicts, onChoices)
        conflictSection(preview.conflicted, choices, onChoices)
        typeChangeSection(preview.updated.filter { it.typeChange != null }, onChoices)
        renameSection(preview, choices, onChoices)
        missingSection(preview, choices, onChoices)
        deletedSection(preview.deleted, choices, onChoices)
        val invalid = preview.updated.filter { it.mergeInvalid }
        if (invalid.isNotEmpty()) {
            item {
                Centered {
                    SectionHeading("Kept as they are", "Merging the package into these notes would break the deck format, so your version stays.")
                    T(invalid.take(MAX_ROWS).joinToString(", ") { it.noteId } + more(invalid.size), Type.mono, c.ink2)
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
        // A restored note (archived or deleted before) is in `updated` with `restored`.
        val restored = preview.updated.count { it.restored }
        Fact(
            "Notes",
            counted(
                preview.added.size to "added", preview.changed.size - restored to "updated", restored to "restored",
                preview.unchanged.size to "unchanged", preview.missing.size to "missing from the package",
            ),
        )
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

/** Deck details that the learner and the package both changed: a choice each, side by side. */
private fun LazyListScope.deckConflictSection(conflicts: List<FieldConflict>, onChoices: (ChoiceChange) -> Unit) {
    if (conflicts.isEmpty()) return
    item { Centered { SectionHeading("Your deck details and the package differ", "Your version stays unless you pick the package's.") } }
    items(conflicts, key = { "deck-conflict:${it.field}" }) { conflict ->
        Centered(Modifier.padding(top = 8.dp)) {
            ConflictChoice(conflict) { pick -> onChoices { copy(deckConflicts = deckConflicts + (conflict.field to pick)) } }
        }
    }
}

/** Learner edits that the package also changed: a choice per field, side by side, per note, or for all at once. */
private fun LazyListScope.conflictSection(notes: List<NoteUpdate>, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    if (notes.isEmpty()) return
    item {
        Centered {
            SectionHeading("Your edits and the package differ", "Your version stays unless you pick the package's.")
            ButtonRow {
                Btn("All mine", { onChoices { pickAll(Pick.Learner) } }, size = BtnSize.Sm)
                Btn("All package", { onChoices { pickAll(Pick.Package) } }, size = BtnSize.Sm)
            }
        }
    }
    for (note in notes) {
        item(key = "conflicts:${note.noteId}") {
            Centered(Modifier.padding(top = 16.dp)) {
                val c = LocalInzaColors.current
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    T(note.noteId, Type.mono, c.ink, Modifier.weight(1f))
                    if (note.conflicts.size > 1) {
                        val all = note.conflicts.map { it.chosen }.distinct().singleOrNull()
                        Segmented(listOf(Pick.Learner to "All mine", Pick.Package to "All package"), all, { pick -> if (pick != null) onChoices { pickNote(note.noteId, pick) } })
                    }
                }
            }
        }
        items(note.conflicts, key = { "conflict:${note.noteId}:${it.field}" }) { conflict ->
            Centered(Modifier.padding(top = 8.dp)) {
                ConflictChoice(conflict) { pick -> onChoices { pick(note.noteId, conflict.field, pick) } }
            }
        }
    }
}

@Composable
private fun ConflictChoice(conflict: FieldConflict, onPick: (Pick) -> Unit) {
    Badge(if (conflict.field == "*") "whole note" else conflict.field)
    Spacer(Modifier.height(6.dp))
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Version("Your version", contentText(conflict.learner), conflict.chosen == Pick.Learner, Modifier.weight(1f)) { onPick(Pick.Learner) }
        Version("Package version", contentText(conflict.`package`), conflict.chosen == Pick.Package, Modifier.weight(1f)) { onPick(Pick.Package) }
    }
    if (conflict.base != kotlinx.serialization.json.JsonNull) {
        T("Last import: ${contentText(conflict.base)}", Type.small, LocalInzaColors.current.ink3, Modifier.padding(top = 6.dp), maxLines = 4)
    }
}

/** The new type's cards for each old card: a mapped card keeps its schedule and history (DECK_DESIGN §11). */
private fun LazyListScope.typeChangeSection(notes: List<NoteUpdate>, onChoices: (ChoiceChange) -> Unit) {
    if (notes.isEmpty()) return
    item {
        Centered {
            SectionHeading("Note types change", "A mapped card keeps its schedule and history; an answered card with no new card is archived.")
        }
    }
    items(notes, key = { "type:${it.noteId}" }) { note ->
        Centered {
            val c = LocalInzaColors.current
            run {
                    val change = note.typeChange ?: return@run
                    Column(Modifier.padding(vertical = 8.dp)) {
                        Row(Modifier.padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            T(note.noteId, Type.mono, c.ink, Modifier.weight(1f, fill = false))
                            T("${change.from} → ${change.to}", Type.meta, c.ink3)
                        }
                        for (old in change.oldCards) {
                            val taken = change.mapping.filterKeys { it != old }.values.toSet()
                            val options = change.newCards.filter { it !in taken }.map { it to variantName(change.to, it) } + (null to "No card")
                            SettingRow("${variantName(change.from, old)} becomes") {
                                Picker(options, change.mapping[old], { new ->
                                    val map = if (new == null) change.mapping - old else change.mapping + (old to new)
                                    onChoices { copy(typeMaps = typeMaps + (note.noteId to map)) }
                                }, "${variantName(change.from, old)} of ${note.noteId}")
                            }
                        }
                    }
            }
            Divider()
        }
    }
}

private fun LazyListScope.renameSection(preview: ImportPreview, choices: ImportChoices, onChoices: (ChoiceChange) -> Unit) {
    if (preview.renames.isEmpty()) return
    item {
        Centered {
            SectionHeading("Possible renames", "A note left the package and a similar one came in. As a rename, the new note keeps the old one's progress.")
            if (preview.renames.size > 1) {
                ButtonRow {
                    Btn("All renames", { onChoices { copy(rejectedRenames = emptySet()) } }, size = BtnSize.Sm)
                    Btn("None", { onChoices { copy(rejectedRenames = preview.renames.map { it.newNote }.toSet()) } }, size = BtnSize.Sm)
                }
            }
        }
    }
    items(preview.renames, key = { "rename:${it.newNote}" }) { r ->
        Centered {
            SettingRow("${r.oldNote} → ${r.newNote}", if (r.accepted) "Same note, renamed" else "Two different notes") {
                Switch(r.accepted, { on ->
                    onChoices { copy(rejectedRenames = if (on) rejectedRenames - r.newNote else rejectedRenames + r.newNote) }
                }, "Treat ${r.oldNote} → ${r.newNote} as a rename")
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
                Btn("Keep all", { onChoices { missingAll(MissingChoice.Keep) } }, size = BtnSize.Sm)
                Btn("Remove all", { onChoices { missingAll(MissingChoice.Remove) } }, size = BtnSize.Sm)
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
        Centered {
            SectionHeading("Notes you deleted", "The package has them again. They stay deleted unless you restore them.")
            if (deleted.size > 1) {
                ButtonRow {
                    Btn("Restore all", { onChoices { copy(restoreDeleted = deleted.toSet()) } }, size = BtnSize.Sm)
                    Btn("Restore none", { onChoices { copy(restoreDeleted = emptySet()) } }, size = BtnSize.Sm)
                }
            }
        }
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

/** One side of a conflict, side by side with the other: [text], or [content] such as a field to write in. The chosen side has an ink edge. */
@Composable
fun Version(
    label: String,
    text: String?,
    chosen: Boolean,
    modifier: Modifier = Modifier,
    content: (@Composable () -> Unit)? = null,
    onClick: () -> Unit,
) {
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
        if (text != null) T(text, Type.body, if (chosen) c.ink else c.ink2, maxLines = 12)
        content?.invoke()
    }
}

/** The most note IDs a line of the preview names. */
private const val MAX_ROWS = 50

/** ` and 12 more` when [total] passes [MAX_ROWS]. */
private fun more(total: Int): String = if (total > MAX_ROWS) " and ${number(total - MAX_ROWS)} more" else ""

/** `6 added · 1 updated`, leaving out zeros; `No changes` when all are zero. */
private fun counted(vararg parts: Pair<Int, String>): String =
    parts.filter { it.first > 0 }.joinToString(" · ") { "${number(it.first)} ${it.second}" }.ifEmpty { "No changes" }
