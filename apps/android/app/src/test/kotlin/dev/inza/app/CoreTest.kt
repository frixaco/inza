package dev.inza.app

import dev.inza.app.core.Core
import dev.inza.app.core.Grade
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.Pick
import dev.inza.app.core.QueueKind
import dev.inza.app.core.RecordStatus
import dev.inza.app.core.SearchQuery
import dev.inza.app.core.StateFilter
import dev.inza.app.core.TargetChoice
import dev.inza.app.core.TargetMode
import dev.inza.app.core.toUserError
import dev.inza.app.ui.contentHtml
import dev.inza.app.ui.editedNote
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors

/**
 * [Core] against the real Rust core (built for this machine): the app's
 * models must decode what the core sends, and the core must accept what the
 * app sends. The sample deck is DECK_DESIGN §13's example.
 *
 * Every test that loads the core runs in the one Robolectric sandbox: the
 * core keeps one table of Kotlin callbacks (HttpTransport) per process, and
 * the bindings of each class loader register their own. Bindings loaded
 * outside the sandbox after it made the sandbox's sync calls fail
 * ("not enough bytes remaining in buffer (0 < 2)").
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class CoreTest {
    private lateinit var dir: File
    private lateinit var core: Core
    private val sample = System.getProperty("inza.sampleDeck")!!

    @Before
    fun open() {
        dir = Files.createTempDirectory("inza-core").toFile()
        core = Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath))
    }

    @After
    fun close() {
        dir.deleteRecursively()
    }

    private suspend fun importSample(choices: ImportChoices = ImportChoices()): String {
        val pkg = core.prepareImport(sample)
        return core.applyImport(pkg, choices).deckId
    }

    @Test
    fun importPreviewsANewDeckThenAnUpdate() = runBlocking<Unit> {
        val pkg = core.prepareImport(sample)
        val first = core.previewImport(pkg, ImportChoices())
        assertEquals(TargetMode.New, first.target.mode)
        // DECK_DESIGN §13: six notes; kaishi-0002-私 has a reverse card, so seven cards.
        assertEquals(SAMPLE_NOTES, first.added.toSet())
        assertEquals(7, first.cards.new.size)

        val deckId = core.applyImport(pkg, ImportChoices()).deckId
        val again = core.previewImport(core.prepareImport(sample), ImportChoices())
        assertEquals(TargetMode.Update, again.target.mode)
        assertEquals(listOf(deckId), again.target.candidates.map { it.id })
        assertTrue(again.added.isEmpty())
        assertEquals(SAMPLE_NOTES, again.unchanged.toSet())
        assertEquals(7, again.cards.kept.size)

        // Separate keeps the stored deck and adds a second one.
        val separate = ImportChoices(target = ImportChoices.Target(TargetChoice.Separate))
        assertEquals(TargetMode.Separate, core.previewImport(core.prepareImport(sample), separate).target.mode)
        core.applyImport(core.prepareImport(sample), separate)
        assertEquals(2, core.decks().size)
    }

    /**
     * Import conflicts take a pick per field, per note, or for all at once
     * (DECK_DESIGN §11 Learner edits); a narrower pick wins over a wider one.
     */
    @Test
    fun importConflictsTakeAPickPerNoteOrForAll() = runBlocking<Unit> {
        val deckId = importSample()
        val key = core.search(SearchQuery(deck = deckId, text = "oxygen")).rows.first().noteKey
        val stored = core.note(key).note
        core.editNote(key, editedNote(stored, mapOf("prompt" to listOf("Oxygen?"), "answer" to listOf("O, mine")), ""))
        val changed = File(dir, "kaishi").also { File(sample).copyRecursively(it) }
        val notes = File(changed, "notes/0001-0250.yaml")
        notes.writeText(notes.readText().replace("prompt: \"Symbol for oxygen?\", answer: O}", "prompt: \"Oxygen symbol?\", answer: O2}"))
        val pkg = core.prepareImport(changed.absolutePath)
        fun picks(choices: ImportChoices) = runBlocking {
            core.previewImport(pkg, choices).conflicted.single().conflicts.associate { it.field to it.chosen }
        }

        assertEquals(mapOf("answer" to Pick.Learner, "prompt" to Pick.Learner), picks(ImportChoices()))
        val all = ImportChoices().pickAll(Pick.Package)
        assertEquals(mapOf("answer" to Pick.Package, "prompt" to Pick.Package), picks(all))
        val note = all.pickNote(key.substringAfter(':'), Pick.Learner)
        assertEquals(mapOf("answer" to Pick.Learner, "prompt" to Pick.Learner), picks(note))
        assertEquals(mapOf("answer" to Pick.Package, "prompt" to Pick.Learner), picks(note.pick(key.substringAfter(':'), "answer", Pick.Package)))
        // A wider pick made later replaces the narrower ones.
        assertEquals(mapOf("answer" to Pick.Package, "prompt" to Pick.Package), picks(note.pickAll(Pick.Package)))
    }

    /** Browse's actions on marked cards reach the core: set due date, reposition, forget, and archive with restore. */
    @Test
    fun markedCardActionsChangeTheCards() = runBlocking<Unit> {
        val deckId = importSample()
        fun rows(state: StateFilter? = null) = runBlocking { core.search(SearchQuery(deck = deckId, state = state)).rows }
        val new = rows(StateFilter.New).take(2).map { it.cardId }

        core.reposition(new, start = 900, step = 10, randomize = false, shiftExisting = false)
        assertEquals(listOf(900, 910), rows().filter { it.cardId in new }.map { it.position }.sorted())

        core.setDue(new, 0, 0, resetInterval = false)
        assertEquals(new.toSet(), rows(StateFilter.Review).map { it.cardId }.toSet())
        assertEquals("due today", new.size, core.queue(deckId).counts.review)

        core.forget(new, resetCounts = true)
        assertTrue(rows(StateFilter.Review).isEmpty())

        val key = rows().first { it.cardId == new[0] }.noteKey
        core.archiveNote(key)
        assertEquals(RecordStatus.Archived, core.note(key).status)
        assertTrue(rows().none { it.noteKey == key })
        core.restoreNote(key)
        assertEquals(RecordStatus.Live, core.note(key).status)
        assertTrue(core.noteCards(key).isNotEmpty() && core.noteCards(key).all { it.status == RecordStatus.Live })
    }

    @Test
    fun answeringMovesOnAndUndoBringsTheCardBack() = runBlocking<Unit> {
        val deckId = importSample()
        val (queue, entry) = core.next(deckId)
        assertNotNull(entry)
        assertEquals(QueueKind.New, entry!!.kind)
        val before = queue.counts

        val front = core.show(entry.cardId, back = false)
        assertEquals(deckId, front.deckId)
        // New cards follow the package order: the first note is oxygen, whose answer is O.
        assertEquals("$deckId:oxygen", front.noteKey)
        assertTrue(front.card.answer.isEmpty())
        assertTrue(core.show(entry.cardId, back = true).card.answer.isNotEmpty())

        val answers = core.previewAnswers(entry.cardId)
        assertTrue(answers.easy.schedule.intervalDays >= answers.good.schedule.intervalDays)

        val revision = core.changes.value
        val result = core.answer(entry.cardId, Grade.Again, 4_000, deckId)
        assertTrue(core.changes.value > revision)
        assertEquals(entry.cardId, result.cardId)
        // Again on a new card starts learning: one fewer new card, one more in learning.
        assertEquals(before.new - 1, result.counts.new)
        assertEquals("Answer", core.undoLabel())

        assertEquals("Answer", core.undo())
        assertEquals(before, core.queue(deckId).counts)
        assertNull(core.undoLabel())
    }

    @Test
    fun theDeckListCountsEachDeckAlone() = runBlocking<Unit> {
        val first = importSample()
        core.applyImport(core.prepareImport(sample), ImportChoices(target = ImportChoices.Target(TargetChoice.Separate)))
        core.answer(core.next(first).second!!.cardId, Grade.Again, 1_000, first)

        val (decks, _) = core.summaries()
        assertEquals(2, decks.size)
        for (d in decks) assertEquals(d.deck.title, core.queue(d.deck.id).counts, d.counts)
        assertNotEquals("one answer moved a card of the first deck only", decks[0].counts, decks[1].counts)
    }

    @Test
    fun aWriteWhoseScreenGoesAwayStillFinishesAndIsAnnounced() = runBlocking<Unit> {
        val deckId = importSample()
        // The core's thread is busy with an earlier call, so the write waits for it.
        val thread = Executors.newSingleThreadExecutor()
        val busy = CountDownLatch(1)
        thread.execute { busy.await() }
        val core = Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath), thread.asCoroutineDispatcher())
        var announced = 0
        core.onLocalChange = { announced++ }
        val revision = core.changes.value
        // The import screen of a recreated activity: its scope ends before the write starts.
        val screen = launch(start = CoroutineStart.UNDISPATCHED) { core.deleteDeck(deckId) }
        screen.cancel()
        busy.countDown()
        screen.join()
        thread.submit { }.get()
        assertTrue(core.decks().none { it.id == deckId })
        assertEquals("sync hears of it", 1, announced)
        assertTrue("screens reload", core.changes.value > revision)
        thread.shutdown()
    }

    @Test
    fun suspendedCardsLeaveTheQueue() = runBlocking<Unit> {
        val deckId = importSample()
        val card = core.next(deckId).second!!.cardId
        core.suspendCards(listOf(card), true)
        val rows = core.search(SearchQuery(deck = deckId)).rows
        assertTrue(rows.first { it.cardId == card }.suspended)
        assertNotEquals(card, core.next(deckId).second?.cardId)
        core.suspendCards(listOf(card), false)
        assertTrue(!core.search(SearchQuery(deck = deckId)).rows.first { it.cardId == card }.suspended)
    }

    @Test
    fun editingANoteKeepsWhatTheEditorDoesNotShow() = runBlocking<Unit> {
        val deckId = importSample()
        val row = core.search(SearchQuery(deck = deckId, text = "oxygen")).rows.first()
        val stored = core.note(row.noteKey)
        val edited = editedNote(stored.note, mapOf("answer" to listOf("O₂ is the molecule; O the element")), "chemistry")
        core.editNote(row.noteKey, edited)

        val after = core.note(row.noteKey)
        assertEquals(listOf("O₂ is the molecule; O the element"), contentHtml(after.note["answer"]))
        assertEquals(stored.note["prompt"], after.note["prompt"])
        assertEquals("[\"chemistry\"]", after.note["tags"].toString())

        // The parts of the richer note keep their labels and media when one part's HTML changes.
        val rich = core.search(SearchQuery(deck = deckId, text = "polite")).rows.first { it.noteKey.endsWith("kaishi-0002-私") }
        val richNote = core.note(rich.noteKey).note
        val html = contentHtml(richNote["answer"]).toMutableList().also { it[0] = "I (polite)" }
        core.editNote(rich.noteKey, editedNote(richNote, mapOf("answer" to html), "jlpt/n5 pronoun"))
        val richAfter = core.note(rich.noteKey).note
        assertEquals("I (polite)", contentHtml(richAfter["answer"])[0])
        assertEquals(richNote["answer"]!!.toString().replace("I (polite, general)", "I (polite)"), richAfter["answer"].toString())
    }

    @Test
    fun anInvalidEditComesBackAsDeckProblems() = runBlocking<Unit> {
        val deckId = importSample()
        val row = core.search(SearchQuery(deck = deckId, text = "oxygen")).rows.first()
        val stored = core.note(row.noteKey)
        try {
            // Well-formed, but `class` is outside the HTML allowlist (DECK_DESIGN §6).
            core.editNote(row.noteKey, editedNote(stored.note, mapOf("prompt" to listOf("<span class=\"x\">O?</span>")), ""))
            fail("A prompt with a class attribute was saved")
        } catch (e: Exception) {
            val error = e.toUserError()
            assertEquals(error.message, "deck", error.kind)
            assertTrue("${error.problems}", error.problems.any { "prompt" in it.toString() })
            // The core's message lists the problems again; the rows show them once.
            assertTrue(error.message, error.problems.none { it.message in error.message })
        }
        assertEquals(stored.note, core.note(row.noteKey).note)
    }

    @Test
    fun settingsPresetsAndStatsRoundTrip() = runBlocking<Unit> {
        val deckId = importSample()
        val preset = core.deckPreset(deckId)
        core.setPreset(preset.copy(preset = preset.preset.copy(newPerDay = 7, learningStepsMins = listOf(2f, 15f))))
        assertEquals(7, core.deckPreset(deckId).preset.newPerDay)
        assertEquals(listOf(2f, 15f), core.deckPreset(deckId).preset.learningStepsMins)

        val own = core.separatePreset(core.deck(deckId), core.deckPreset(deckId))
        assertEquals("deck-$deckId", own.id)
        assertEquals(own.id, core.deck(deckId).preset)
        // The deck's own preset is separate: a change to it leaves the default alone.
        core.setPreset(own.copy(preset = own.preset.copy(newPerDay = 3)))
        assertEquals(3, core.deckPreset(deckId).preset.newPerDay)
        val other = importSample(ImportChoices(target = ImportChoices.Target(TargetChoice.Separate)))
        assertEquals(preset.id, core.deck(other).preset)
        assertEquals(7, core.deckPreset(other).preset.newPerDay)

        val user = core.userSettings()
        core.setUserSettings(user.copy(typedAnswers = !user.typedAnswers, settings = user.settings.copy(dayStartHour = 5)))
        assertEquals(!user.typedAnswers, core.userSettings().typedAnswers)
        assertEquals(5, core.userSettings().settings.dayStartHour)

        val stats = core.stats(deckId, 7)
        assertEquals(7, stats.forecast.size)
        assertEquals(7, stats.totalCards)
        assertEquals(7, stats.newCards)
    }

    @Test
    fun deletingADeckCanBeUndone() = runBlocking<Unit> {
        val deckId = importSample()
        core.deleteDeck(deckId)
        assertTrue(core.decks().isEmpty())
        core.undo()
        assertEquals(listOf(deckId), core.decks().map { it.id })
    }

    /** An export keeps every ID (DECK_DESIGN §11, source of truth): imported again, it updates the same deck and changes nothing. */
    @Test
    fun anExportImportsAgainAsTheSameDeckUnchanged() = runBlocking<Unit> {
        val deckId = importSample()
        // As the app exports: on its transfer connection, into a file.
        val zip = File(dir, "export.zip")
        AccountStore.open(File(dir, "inza.sqlite").absolutePath).use { it.exportZipFile(deckId, false, zip.absolutePath) }
        val again = core.previewImport(core.prepareImport(zip.absolutePath), ImportChoices())
        assertEquals(TargetMode.Update, again.target.mode)
        assertEquals(deckId, again.target.deckId)
        assertEquals(SAMPLE_NOTES, again.unchanged.toSet())
        assertTrue(again.added.isEmpty() && again.changed.isEmpty() && again.missing.isEmpty())
    }

    private companion object {
        val SAMPLE_NOTES = setOf("oxygen", "kaishi-0002-私", "wa-topic", "de-tisch", "rust-move", "rust-borrow-scope")
    }
}
