package dev.inza.app

import dev.inza.app.core.Core
import dev.inza.app.core.Grade
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.QueueKind
import dev.inza.app.core.SearchQuery
import dev.inza.app.core.TargetChoice
import dev.inza.app.core.TargetMode
import dev.inza.app.core.toUserError
import dev.inza.app.ui.contentHtml
import dev.inza.app.ui.editedNote
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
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
import java.io.File
import java.nio.file.Files

/**
 * [Core] against the real Rust core (built for this machine): the app's
 * models must decode what the core sends, and the core must accept what the
 * app sends. The sample deck is DECK_DESIGN §13's example.
 */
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
        assertTrue(first.added.isNotEmpty())
        assertTrue(first.cards.new.size >= first.added.size)

        val deckId = core.applyImport(pkg, ImportChoices()).deckId
        val again = core.previewImport(core.prepareImport(sample), ImportChoices())
        assertEquals(TargetMode.Update, again.target.mode)
        assertEquals(listOf(deckId), again.target.candidates.map { it.id })
        assertTrue(again.added.isEmpty())
        assertEquals(first.added.size, again.unchanged.size)

        // Separate keeps the stored deck and adds a second one.
        val separate = ImportChoices(target = ImportChoices.Target(TargetChoice.Separate))
        assertEquals(TargetMode.Separate, core.previewImport(core.prepareImport(sample), separate).target.mode)
        core.applyImport(core.prepareImport(sample), separate)
        assertEquals(2, core.decks().size)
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
        val back = core.show(entry.cardId, back = true)
        assertTrue(back.card.answer.isNotEmpty() || back.card.front.isNotEmpty())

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
        var announced = 0
        core.onLocalChange = { announced++ }
        val revision = core.changes.value
        // The import screen of a recreated activity: its scope ends while the write runs.
        val screen = launch(start = CoroutineStart.UNDISPATCHED) { core.deleteDeck(deckId) }
        screen.cancel()
        screen.join()
        assertTrue(core.decks().none { it.id == deckId })
        assertEquals("sync hears of it", 1, announced)
        assertTrue("screens reload", core.changes.value > revision)
    }

    @Test
    fun slowDeckCountsDoNotHoldUpStudy() = runBlocking<Unit> {
        val deckId = importSample()
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        val release = java.util.concurrent.CountDownLatch(1)
        // The deck list's read on its own connection, stuck as on a very large account.
        val slow = object : dev.inza.ffi.AccountStoreInterface by real {
            override fun call(op: String, argsJson: String): String {
                if (op == "deck_counts") release.await()
                return real.call(op, argsJson)
            }
        }
        val split = Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath), aside = lazyOf(slow))
        val list = async(Dispatchers.IO) { split.summaries() }
        val next = withTimeoutOrNull(5_000) { split.next(deckId) }
        assertNotNull("study reads while the deck list waits", next?.second)
        release.countDown()
        assertEquals(1, list.await().first.size)
    }

    @Test
    fun suspendedCardsLeaveTheQueue() = runBlocking<Unit> {
        val deckId = importSample()
        val card = core.next(deckId).second!!.cardId
        core.suspendCards(listOf(card), true)
        val rows = core.search(SearchQuery(deck = deckId))
        assertTrue(rows.first { it.cardId == card }.suspended)
        assertNotEquals(card, core.next(deckId).second?.cardId)
        core.suspendCards(listOf(card), false)
        assertTrue(!core.search(SearchQuery(deck = deckId)).first { it.cardId == card }.suspended)
    }

    @Test
    fun editingANoteKeepsWhatTheEditorDoesNotShow() = runBlocking<Unit> {
        val deckId = importSample()
        val row = core.search(SearchQuery(deck = deckId, text = "oxygen")).first()
        val stored = core.note(row.noteKey)
        val edited = editedNote(stored.note, mapOf("answer" to listOf("O₂ is the molecule; O the element")), "chemistry")
        core.editNote(row.noteKey, edited)

        val after = core.note(row.noteKey)
        assertEquals(listOf("O₂ is the molecule; O the element"), contentHtml(after.note["answer"]))
        assertEquals(stored.note["prompt"], after.note["prompt"])
        assertEquals("[\"chemistry\"]", after.note["tags"].toString())

        // The parts of the richer note keep their labels and media when one part's HTML changes.
        val rich = core.search(SearchQuery(deck = deckId, text = "polite")).first { it.noteKey.endsWith("kaishi-0002-私") }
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
        val row = core.search(SearchQuery(deck = deckId, text = "oxygen")).first()
        val stored = core.note(row.noteKey)
        try {
            core.editNote(row.noteKey, editedNote(stored.note, mapOf("prompt" to listOf("")), ""))
            fail("A prompt_response note without a prompt was saved")
        } catch (e: Exception) {
            val error = e.toUserError()
            assertTrue("kind ${error.kind}: ${error.message}", error.kind == "deck" || error.kind == "invalid")
            assertTrue(error.message.isNotBlank())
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
        assertTrue(stats.totalCards > 0)
        assertEquals(stats.totalCards, stats.newCards)

        assertTrue(core.issues().conflicts.isEmpty())
        core.mediaStatus()
    }

    @Test
    fun deletingADeckCanBeUndone() = runBlocking<Unit> {
        val deckId = importSample()
        core.deleteDeck(deckId)
        assertTrue(core.decks().isEmpty())
        core.undo()
        assertEquals(listOf(deckId), core.decks().map { it.id })
    }

    @Test
    fun exportWritesAZip() = runBlocking<Unit> {
        val deckId = importSample()
        val zip = core.exportZip(deckId, includePersonal = false)
        // A ZIP starts with the local file header signature.
        assertEquals(listOf(0x50, 0x4B, 0x03, 0x04), zip.take(4).map { it.toInt() and 0xFF })
    }
}
