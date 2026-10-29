package dev.inza.app

import androidx.test.core.app.ApplicationProvider
import dev.inza.app.core.Core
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
import org.junit.Assert.assertNotEquals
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

    @Test
    fun aGradeShowsTheNextCardWithoutReadingTheQueueAgain() = runBlocking<Unit> {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        var queueReads = 0
        val counting = object : AccountStoreInterface by real {
            override fun studyQueue(filterJson: String): String = real.studyQueue(filterJson).also { queueReads++ }
            override fun nextCard(filterJson: String): String? = real.nextCard(filterJson).also { queueReads++ }
        }
        val core = Core(counting)
        val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val playback = Playback(context, MediaRepository(core, { null }, context.cacheDir), MainScope())
        val session = StudySession(core, playback, deck)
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

    /** The app's own wiring: the deck list's counts see an answer at once (no connection with a stale study index). */
    @Test
    fun theDeckListCountsFollowAnAnswer() = runBlocking<Unit> {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val graph = AppGraph(context, dev.inza.app.account.Account(context))
        try {
            val core = graph.core
            val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
            val before = core.summaries().first.single { it.deck.id == deck }.counts
            core.answer(core.next(deck).second!!.cardId, Grade.Good, 1_000, deck)
            val after = core.summaries().first.single { it.deck.id == deck }.counts
            assertEquals(before.new - 1, after.new)
            assertEquals(core.queue(deck).counts, after)
        } finally {
            graph.close()
        }
    }

    @Test
    fun theBackIsReadBeforeTheRevealAndAgainAfterAChange() = runBlocking<Unit> {
        val real = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        var backReads = 0
        val counting = object : AccountStoreInterface by real {
            override fun previewAnswers(cardId: String): String = real.previewAnswers(cardId).also { backReads++ }
        }
        val core = Core(counting)
        val deck = core.applyImport(core.prepareImport(System.getProperty("inza.sampleDeck")!!), ImportChoices()).deckId
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val playback = Playback(context, MediaRepository(core, { null }, context.cacheDir), MainScope())
        val session = StudySession(core, playback, deck)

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
