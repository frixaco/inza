package dev.inza.app

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import dev.inza.app.account.Account
import dev.inza.app.core.Core
import dev.inza.app.core.DueCounts
import dev.inza.app.core.Grade
import dev.inza.app.core.ImportChoices
import dev.inza.app.media.MediaRepository
import dev.inza.app.media.Playback
import dev.inza.app.ui.StudySession
import dev.inza.app.ui.StudyView
import dev.inza.ffi.AccountStore
import dev.inza.ffi.AccountStoreInterface
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.nio.file.Files

/**
 * A study session against the real core. On a large deck each read of the
 * study queue takes seconds, so a grade must not read it again after the
 * answer, which already built it.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class StudySessionTest {
    private val dir: File = Files.createTempDirectory("inza-study").toFile()

    @After
    fun close() {
        dir.deleteRecursively()
    }

    private val real by lazy { AccountStore.open(File(dir, "inza.sqlite").absolutePath) }

    /** A session over [store] (the real store with some calls counted) on the sample deck: the core, the session, the deck. */
    private suspend fun sessionOn(store: AccountStoreInterface): Triple<Core, StudySession, String> {
        val core = Core(store)
        val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
        val context = ApplicationProvider.getApplicationContext<Context>()
        val playback = Playback(context, MediaRepository(core, { null }, MainScope(), context.cacheDir), MainScope())
        return Triple(core, StudySession(core, playback, deck), deck)
    }

    @Test
    fun aGradeShowsTheNextCardWithoutReadingTheQueueAgain() = runBlocking<Unit> {
        var queueReads = 0
        val (core, session, deck) = sessionOn(object : AccountStoreInterface by real {
            override fun studyQueue(filterJson: String): String = real.studyQueue(filterJson).also { queueReads++ }
            override fun studyNext(filterJson: String): String = real.studyNext(filterJson).also { queueReads++ }
        })
        session.start()
        val first = (session.view as StudyView.Card).shown.cardId
        val before = session.counts
        session.reveal()

        queueReads = 0
        session.grade(Grade.Good)
        // A refresh for the session's own change does nothing.
        session.refresh()
        assertEquals("no queue read besides the answer's own", 0, queueReads)
        val shown = session.view as StudyView.Card
        assertNotEquals(first, shown.shown.cardId)
        assertTrue(!shown.revealed)
        assertEquals(before.new - 1, session.counts.new)
        assertEquals("the counts are the queue's", core.queue(deck).counts, session.counts)
    }

    /**
     * The app's wiring: the screens read on one connection, and sync writes
     * on its own. The deck list's counts see what the other connection
     * committed (an answer pulled from another device), with no restart.
     */
    @Test
    fun theDeckListSeesAnAnswerTheSyncConnectionCommitted() = runBlocking<Unit> {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val graph = AppGraph(context, Account(context))
        try {
            val core = graph.core
            val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
            val before = core.summaries().first.single { it.deck.id == deck }.counts
            val other = Core(AccountStore.open(File(context.filesDir, "account/${graph.database}").absolutePath))
            other.answer(other.next(deck).second!!.cardId, Grade.Again, 1_000, deck)
            val after = core.summaries().first.single { it.deck.id == deck }.counts
            assertEquals(DueCounts(new = before.new - 1, learning = before.learning + 1, review = before.review), after)
        } finally {
            graph.close()
        }
    }

    /**
     * Undo takes back only the screens' own change (`undo_own`). After a
     * commit on another connection, the session's undo changes nothing and
     * the notice gives the core's reason; both changes stay.
     */
    @Test
    fun aWriteOnAnotherConnectionBlocksUndo() = runBlocking<Unit> {
        val (core, session, deck) = sessionOn(real)
        session.start()
        session.reveal()
        session.grade(Grade.Good)
        assertEquals("Answer", session.undoLabel)

        AccountStore.open(File(dir, "inza.sqlite").absolutePath).use { store ->
            val other = Core(store)
            other.bury(listOf(other.next(deck).second!!.cardId))
        }
        val both = core.queue(deck).counts
        session.undo()
        assertNull(session.error)
        assertEquals(
            "Not undone: another program or a sync changed this account after your last change here. Undo takes back only your own last change.",
            session.notice,
        )
        assertNull(session.undoLabel)
        assertEquals("the answer and the other connection's change stay", both, core.queue(deck).counts)
    }

    /** An undone answer shows its card again, unanswered, and says nothing more: the card is the message. */
    @Test
    fun undoingAnAnswerShowsItsCardAgain() = runBlocking<Unit> {
        val (core, session, deck) = sessionOn(real)
        session.start()
        val first = (session.view as StudyView.Card).shown.cardId
        val before = core.queue(deck).counts
        session.reveal()
        session.grade(Grade.Again)
        assertEquals(1, session.answeredCount)

        session.undo()
        val shown = session.view as StudyView.Card
        assertEquals(first, shown.shown.cardId)
        assertFalse(shown.revealed)
        assertEquals(0, session.answeredCount)
        assertNull(session.notice)
        assertEquals(before, core.queue(deck).counts)
    }

    /** Undo stops at an import (core round 9): the notice says why, and nothing is undone. */
    @Test
    fun undoRightAfterAnImportSaysItCannotBeUndone() = runBlocking<Unit> {
        val (core, session, deck) = sessionOn(real)
        session.start()
        assertNull("the button is off", session.undoLabel)
        val before = core.queue(deck).counts
        session.undo()
        assertNull(session.error)
        assertEquals("Not undone: the last change (Import) cannot be undone; change or delete what it did instead.", session.notice)
        assertEquals(before, core.queue(deck).counts)
    }

    @Test
    fun theBackIsReadBeforeTheRevealAndAgainAfterAChange() = runBlocking<Unit> {
        var backReads = 0
        val (core, session) = sessionOn(object : AccountStoreInterface by real {
            override fun previewAnswers(cardId: String): String = real.previewAnswers(cardId).also { backReads++ }
        })

        session.start()
        session.prepareBack()
        backReads = 0
        session.reveal()
        assertEquals("the reveal uses the back read ahead", 0, backReads)
        val revealed = session.view as StudyView.Card
        assertTrue(revealed.revealed)
        assertEquals(Grade.entries.toSet(), revealed.intervals.keys)

        // A change after the back was read (here: the next card's note is suspended
        // and unsuspended elsewhere) makes the reveal read it again.
        session.grade(Grade.Good)
        session.prepareBack()
        val next = (session.view as StudyView.Card).shown.cardId
        core.suspendCards(listOf(next), true)
        core.suspendCards(listOf(next), false)
        backReads = 0
        session.reveal()
        assertEquals(1, backReads)
        assertTrue((session.view as StudyView.Card).revealed)
    }
}
