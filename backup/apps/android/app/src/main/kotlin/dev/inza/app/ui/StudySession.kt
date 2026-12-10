package dev.inza.app.ui

import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.tracing.traceAsync
import dev.inza.app.core.AllAnswers
import dev.inza.app.core.Core
import dev.inza.app.core.DueCounts
import dev.inza.app.core.Grade
import dev.inza.app.core.QueueEntry
import dev.inza.app.core.QueueKind
import dev.inza.app.core.ShownCard
import dev.inza.app.core.StudyQueue
import dev.inza.app.core.NOTHING_TO_UNDO
import dev.inza.app.core.UNDO_BLOCKED
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.media.Playback
import dev.inza.cardview.CardViewState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** What the study screen shows. */
sealed interface StudyView {
    data object Loading : StudyView

    /** One card, front or back. [intervals] are the grade buttons' waits, once revealed. */
    data class Card(
        val shown: ShownCard,
        val kind: QueueKind,
        val revealed: Boolean,
        val intervals: Map<Grade, String> = emptyMap(),
    ) : StudyView

    /** Only intraday learning cards are left, and the first comes back at [atMs]. */
    data class Waiting(val atMs: Long) : StudyView

    /** Nothing more is due in this deck today. */
    data object Done : StudyView
}

/**
 * One study session of one deck: the shown card, its side, and the counts.
 * It lives on the navigation stack ([Nav.retain]), so editing the shown
 * note and coming back keeps the card. Operations run one at a time.
 */
@Stable
class StudySession(private val core: Core, private val playback: Playback, private val deckId: String) {
    var view by mutableStateOf<StudyView>(StudyView.Loading)
        private set
    var counts by mutableStateOf(DueCounts())
        private set
    /** The change undo would take back (the core's `own_undo_label`, such as `Answer`); null when undo would refuse. */
    var undoLabel by mutableStateOf<String?>(null)
        private set
    var error by mutableStateOf<UserError?>(null)
        private set

    /** What the last action did besides the obvious (a leech, an undo, a refused undo); stays until [dismissNotice]. */
    var notice by mutableStateOf<String?>(null)
        private set

    /** The grade being saved: its button stays pressed until the next card shows. */
    var pressed by mutableStateOf<Grade?>(null)
        private set

    /** Typed answers and open hints of the shown card; kept across the reveal. */
    var cardState by mutableStateOf(CardViewState())
        private set

    private val lock = Mutex()
    private var shownAtMs = 0L

    /** The account revision this session last read; changes after it come from elsewhere. */
    private var seen = -1L

    /** The shown card's back and its grade schedules, read at [revision] before the reveal ([prepareBack]). */
    private class Back(val cardId: String, val revision: Long, val shown: ShownCard, val answers: AllAnswers)

    private var back: Back? = null

    /** Cards answered in this session, latest last, so undoing an answer shows its card again. */
    private val answered = ArrayDeque<String>()

    /** The number of answers in this session (less the undone ones). */
    var answeredCount by mutableStateOf(0)
        private set

    /** Runs [block] alone; with [onlyIfChanged], only when the account changed since this session last read it. */
    private suspend fun run(onlyIfChanged: Boolean = false, block: suspend () -> Unit) = lock.withLock {
        // Checked under the lock: a change this session made itself is seen by the time it is released.
        if (onlyIfChanged && core.changes.value == seen) return@withLock
        try {
            block()
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = e.toUserError()
        }
        seen = core.changes.value
        undoLabel = runCatching { core.undoLabel() }.getOrNull()
    }

    fun dismissNotice() {
        notice = null
    }

    /** Shows the next card, or [cardId] when given. */
    suspend fun start(cardId: String? = null) = traceAsync("study.start", 0) { run { next(cardId) } }

    private suspend fun next(cardId: String? = null) {
        val (queue, entry) = core.next(deckId)
        counts = queue.counts
        val id = cardId ?: entry?.cardId
        if (id == null) {
            playback.stop()
            view = waitingOrDone(queue)
            return
        }
        show(id, (queue.learning + queue.main).firstOrNull { it.cardId == id }?.kind ?: entry?.kind ?: QueueKind.New)
    }

    private suspend fun show(id: String, kind: QueueKind) {
        val front = core.show(id, back = false)
        pressed = null
        cardState = CardViewState()
        view = StudyView.Card(front, kind, revealed = false)
        shownAtMs = System.currentTimeMillis()
        autoplay(front)
    }

    private fun waitingOrDone(queue: StudyQueue): StudyView {
        val first: QueueEntry = queue.learning.firstOrNull() ?: return StudyView.Done
        val due = first.dueMs ?: return StudyView.Done
        return StudyView.Waiting(due - queue.learnAheadSecs * 1000L)
    }

    private fun autoplay(card: ShownCard) {
        if (card.autoplay) playback.play(card.card.autoplay, card.media) else playback.stop()
    }

    private suspend fun readBack(cardId: String): Back {
        val revision = core.changes.value
        return Back(cardId, revision, core.show(cardId, back = true), core.previewAnswers(cardId))
    }

    /**
     * Reads the shown card's back while the learner looks at the front, so
     * the reveal does not wait for the core. A change to the account in the
     * meantime makes the reveal read it again.
     */
    suspend fun prepareBack() = lock.withLock {
        val v = view as? StudyView.Card ?: return@withLock
        if (v.revealed || back?.cardId == v.shown.cardId) return@withLock
        back = try {
            readBack(v.shown.cardId)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            null // The reveal reads it again and shows the error.
        }
    }

    suspend fun reveal() = traceAsync("study.reveal", 0) { revealNow() }

    private suspend fun revealNow() = run {
        val v = view as? StudyView.Card ?: return@run
        if (v.revealed) return@run
        val b = back?.takeIf { it.cardId == v.shown.cardId && it.revision == core.changes.value } ?: readBack(v.shown.cardId)
        back = null
        val now = System.currentTimeMillis()
        view = v.copy(shown = b.shown, revealed = true, intervals = Grade.entries.associateWith { intervalLabel(b.answers.byGrade(it).schedule, now) })
        autoplay(b.shown)
    }

    /** Answers the shown card and moves on; a leech says so in [notice]. */
    suspend fun grade(grade: Grade) = traceAsync("study.grade", 0) { gradeNow(grade) }

    private suspend fun gradeNow(grade: Grade) {
        run {
            val v = view as? StudyView.Card ?: return@run
            if (!v.revealed) return@run
            pressed = grade
            val result = core.answer(v.shown.cardId, grade, System.currentTimeMillis() - shownAtMs, deckId)
            answered.addLast(v.shown.cardId)
            answeredCount = answered.size
            notice = when {
                result.suspended -> "That card is a leech: it was suspended. Edit it or unsuspend it in Browse."
                result.leeched -> "That card is a leech: it was tagged leech. Rewriting it often helps."
                else -> null
            }
            // The answer already built the queue: its next card and counts, with no second read
            // (on a large deck each read of the queue takes seconds).
            val following = result.next
            if (following == null) {
                next()
            } else {
                counts = result.counts
                show(following.cardId, following.kind)
            }
        }
        pressed = null
    }

    /**
     * Undoes this app's last change. An undone answer shows its card again;
     * another change says what it was, and a refused undo why, in [notice].
     */
    suspend fun undo() = run {
        val label = try {
            core.undo()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            val refused = e.toUserError()
            // The core refuses after another program's or a sync's change, and at an import or a history delete.
            if (refused.kind != UNDO_BLOCKED && refused.kind != NOTHING_TO_UNDO && !refused.message.startsWith("Not undone")) throw e
            notice = refused.message
            return@run
        }
        // The core labels an undone review "Answer" (crates/core study.rs); the card on screen again says what it did.
        val card = if (label == "Answer") answered.removeLastOrNull() else null
        answeredCount = answered.size
        notice = if (label == "Answer") null else "Undone: $label."
        next(card)
    }

    /** Suspends or buries the shown card and moves on. */
    suspend fun setAside(suspend: Boolean) = run {
        val v = view as? StudyView.Card ?: return@run
        if (suspend) core.suspendCards(listOf(v.shown.cardId), true) else core.bury(listOf(v.shown.cardId))
        next()
    }

    /**
     * Catches up with a change made elsewhere: a sync, or an edit of the
     * shown note. The shown side is drawn again in place (typed text stays);
     * a card that went away gives way to the next one.
     */
    suspend fun refresh() {
        if (core.changes.value == seen) return
        run(onlyIfChanged = true) {
            when (val v = view) {
                is StudyView.Card -> try {
                    counts = core.queue(deckId).counts
                    view = v.copy(shown = core.show(v.shown.cardId, v.revealed))
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    next()
                }
                else -> next()
            }
        }
    }

    fun replay() {
        (view as? StudyView.Card)?.shown?.let { playback.play(it.card.autoplay, it.media) }
    }
}
