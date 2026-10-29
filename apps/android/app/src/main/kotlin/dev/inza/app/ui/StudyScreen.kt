package dev.inza.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.tracing.traceAsync
import dev.inza.app.core.AllAnswers
import dev.inza.app.core.Core
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.core.DueCounts
import dev.inza.app.core.Grade
import dev.inza.app.core.QueueEntry
import dev.inza.app.core.QueueKind
import dev.inza.app.core.ShownCard
import dev.inza.app.core.StudyQueue
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.media.CardMediaRenderer
import dev.inza.app.media.Playback
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.BadgeKind
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.CountsRow
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.GradeBar
import dev.inza.app.ui.components.keepClearOfNotices
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.TopBar
import dev.inza.app.ui.components.Type
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.PlayItem
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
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
    var canUndo by mutableStateOf(false)
        private set
    var error by mutableStateOf<UserError?>(null)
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
        canUndo = runCatching { core.undoLabel() != null }.getOrDefault(false)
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

    /** Answers the shown card and moves on; returns a note about a leech, if the answer made one. */
    suspend fun grade(grade: Grade): String? = traceAsync("study.grade", 0) { gradeNow(grade) }

    private suspend fun gradeNow(grade: Grade): String? {
        var leech: String? = null
        run {
            val v = view as? StudyView.Card ?: return@run
            if (!v.revealed) return@run
            val result = core.answer(v.shown.cardId, grade, System.currentTimeMillis() - shownAtMs, deckId)
            answered.addLast(v.shown.cardId)
            leech = when {
                result.suspended -> "This card is a leech and is now suspended."
                result.leeched -> "This card is a leech: its note is tagged leech."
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
        return leech
    }

    /** Undoes the last change and returns its label; an undone answer shows its card again. */
    suspend fun undo(): String? {
        var label: String? = null
        run {
            label = core.undo()
            val card = if (label == "Answer") answered.removeLastOrNull() else null
            next(card)
        }
        return label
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

@Composable
fun StudyScreen(ctx: ScreenContext, deckId: String, title: String, onBack: (() -> Unit)?) {
    val graph = ctx.graph
    val session = ctx.nav.retain("study:$deckId") { StudySession(graph.core, graph.playback, deckId) }
    val scope = rememberCoroutineScope()
    val revision by graph.core.changes.collectAsState()
    val focus = remember { FocusRequester() }
    var menu by remember { mutableStateOf(false) }

    LaunchedEffect(session) {
        if (session.view == StudyView.Loading) session.start()
        runCatching { focus.requestFocus() }
    }
    LaunchedEffect(revision) { session.refresh() }
    // The back is read while the learner looks at the front.
    val front = (session.view as? StudyView.Card)?.takeIf { !it.revealed }?.shown
    LaunchedEffect(front) { if (front != null) session.prepareBack() }
    // Intraday learning comes back by itself.
    val waiting = session.view as? StudyView.Waiting
    LaunchedEffect(waiting) {
        if (waiting != null) {
            delay((waiting.atMs - System.currentTimeMillis()).coerceAtLeast(0) + 500)
            session.start()
        }
    }
    DisposableEffect(session) { onDispose { graph.playback.stop() } }

    val actions = StudyActions(
        reveal = { scope.launch { session.reveal() } },
        grade = { g -> scope.launch { session.grade(g)?.let(ctx::notify) } },
        undo = { scope.launch { session.undo()?.let { ctx.notify("Undid: $it") } } },
        replay = session::replay,
        menu = { menu = true },
    )
    val shown = (session.view as? StudyView.Card)?.shown
    val hooks = remember(shown, revision) {
        CardViewHooks(
            media = if (shown != null) CardMediaRenderer(graph.media, shown.media, graph.playback, revision) else dev.inza.cardview.PlaceholderMediaRenderer,
            math = graph.math,
            onPlay = { slot -> shown?.let { graph.playback.play(listOf(PlayItem(slot.key, slot.kind, slot.src)), it.media) } },
            comparer = CoreTypedComparer,
        )
    }
    StudyContent(
        title = title,
        view = session.view,
        counts = session.counts,
        canUndo = session.canUndo,
        error = session.error,
        cardState = session.cardState,
        hooks = hooks,
        wide = ctx.wide,
        onBack = onBack,
        actions = actions,
        modifier = Modifier
            .focusRequester(focus)
            .focusable()
            .onKeyEvent { e -> e.type == KeyEventType.KeyDown && studyKey(e.key, e.isCtrlPressed || e.isMetaPressed, e.isAltPressed, session.view, actions, edit = { shown?.let { ctx.nav.push(Route.EditNote(it.noteKey)) } }) },
    )
    if (menu && shown != null) {
        CardMenu(
            onEdit = { menu = false; ctx.nav.push(Route.EditNote(shown.noteKey)) },
            onBury = { menu = false; scope.launch { session.setAside(suspend = false); ctx.notify(Notice("Buried until tomorrow.", "Undo" to actions.undo)) } },
            onSuspend = { menu = false; scope.launch { session.setAside(suspend = true); ctx.notify(Notice("Suspended.", "Undo" to actions.undo)) } },
            onDismiss = { menu = false },
        )
    }
}

class StudyActions(
    val reveal: () -> Unit = {},
    val grade: (Grade) -> Unit = {},
    val undo: () -> Unit = {},
    val replay: () -> Unit = {},
    val menu: () -> Unit = {},
)

/**
 * The study keys (a hardware keyboard): Space or Enter shows the answer,
 * 1–4 grade, Z or Ctrl+Z undoes, R replays, E edits the note. Keys typed
 * into an answer field never reach here: the field takes them first.
 */
private fun studyKey(key: Key, ctrl: Boolean, alt: Boolean, view: StudyView, actions: StudyActions, edit: () -> Unit): Boolean {
    if (alt) return false
    val card = view as? StudyView.Card
    val grade = when (key) {
        Key.One, Key.NumPad1 -> Grade.Again
        Key.Two, Key.NumPad2 -> Grade.Hard
        Key.Three, Key.NumPad3 -> Grade.Good
        Key.Four, Key.NumPad4 -> Grade.Easy
        else -> null
    }
    when {
        key == Key.Z -> actions.undo()
        ctrl -> return false
        card != null && !card.revealed && (key == Key.Spacebar || key == Key.Enter || key == Key.NumPadEnter) -> actions.reveal()
        card != null && card.revealed && grade != null -> actions.grade(grade)
        card != null && key == Key.R -> actions.replay()
        card != null && key == Key.E -> edit()
        else -> return false
    }
    return true
}

private val CardMinHeight = 360.dp

/** The time now, updated every 30 seconds, for a countdown in minutes. */
@Composable
private fun rememberClock(): Long {
    val now by produceState(System.currentTimeMillis()) {
        while (true) {
            delay(30_000)
            value = System.currentTimeMillis()
        }
    }
    return now
}

/** The vertical padding inside [CardSurface] (24 above, 40 below). */
private val CardPadding = 64.dp

@Composable
fun StudyContent(
    title: String,
    view: StudyView,
    counts: DueCounts,
    canUndo: Boolean,
    error: UserError?,
    cardState: CardViewState,
    hooks: CardViewHooks,
    wide: Boolean,
    onBack: (() -> Unit)?,
    actions: StudyActions,
    modifier: Modifier = Modifier,
) {
    val c = LocalInzaColors.current
    val maxCard = if (wide) 760.dp else 640.dp
    val card = view as? StudyView.Card
    Column(modifier.fillMaxSize().imePadding().testTag("study")) {
        TopBar(title, onBack, backLabel = "Decks") {
            if (card?.shown?.card?.autoplay?.isNotEmpty() == true) Btn("Replay", actions.replay, kind = BtnKind.Ghost, size = BtnSize.Sm, shortcut = "R")
            Btn("Undo", actions.undo, kind = BtnKind.Ghost, size = BtnSize.Sm, enabled = canUndo, shortcut = "Z")
            if (card != null) Btn("More", actions.menu, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp), horizontalArrangement = Arrangement.Center) {
            val current = when (card?.kind) {
                QueueKind.New -> 0
                QueueKind.Learning, QueueKind.InterdayLearning -> 1
                QueueKind.Review -> 2
                null -> -1
            }
            CountsRow(counts, cell = 64.dp, fontSize = 20, current = current)
        }
        if (error != null) ErrorText(error, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp))
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            when (view) {
                StudyView.Loading -> {}
                StudyView.Done -> EmptyState(
                    "Done for today",
                    "Every card due in this deck today is studied. New reviews come tomorrow.",
                    action = onBack?.let { back -> { Btn("Back to decks", back) } },
                )
                is StudyView.Waiting -> EmptyState(
                    "Learning cards come back ${inLabel(view.atMs, rememberClock())}",
                    "They show here by themselves. Nothing else is due in this deck today.",
                    action = onBack?.let { back -> { Btn("Back to decks", back) } },
                )
                is StudyView.Card -> CardArea(view, cardState, hooks, maxCard)
            }
        }
        if (card != null) {
            Box(Modifier.fillMaxWidth().keepClearOfNotices().padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp), contentAlignment = Alignment.Center) {
                if (card.revealed) {
                    GradeBar(card.intervals, actions.grade, Modifier.widthIn(max = maxCard).testTag("grades"))
                } else {
                    Btn(
                        "Show answer",
                        actions.reveal,
                        Modifier.widthIn(max = maxCard).fillMaxWidth().testTag("reveal"),
                        kind = BtnKind.Solid,
                        size = BtnSize.Xl,
                        shortcut = "Space",
                    )
                }
            }
        }
    }
}

@Composable
private fun CardArea(view: StudyView.Card, cardState: CardViewState, hooks: CardViewHooks, maxCard: androidx.compose.ui.unit.Dp) {
    val c = LocalInzaColors.current
    val shown = view.shown
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // The face never moves on the reveal: the back starts where the centered front was.
        var frontHeight by remember(shown.cardId) { mutableStateOf<Int?>(null) }
        val density = LocalDensity.current
        val bar = 32.dp
        val inner = CardMinHeight - CardPadding - bar
        val top = if (view.revealed) frontHeight?.let { with(density) { ((inner - it.toDp()) / 2).coerceAtLeast(0.dp) } } ?: 0.dp else 0.dp
        CardSurface(
            Modifier.widthIn(max = maxCard).fillMaxWidth().testTag("card"),
            minHeight = CardMinHeight,
            contentAlignment = Alignment.TopCenter,
        ) {
            Column(Modifier.fillMaxWidth()) {
                Row(Modifier.fillMaxWidth().height(bar), verticalAlignment = Alignment.Top) {
                    T("${shown.deckTitle} · ${shown.noteKey.substringAfter(':')}", Type.legend, c.ink3, Modifier.weight(1f), maxLines = 1)
                    when (view.kind) {
                        QueueKind.New -> Badge("new", BadgeKind.New)
                        QueueKind.Learning, QueueKind.InterdayLearning -> Badge("learning", BadgeKind.Learn)
                        QueueKind.Review -> Badge("review", BadgeKind.Review)
                    }
                }
                Box(
                    Modifier.fillMaxWidth().heightIn(min = inner),
                    contentAlignment = if (view.revealed) Alignment.TopCenter else Alignment.Center,
                ) {
                    CardView(
                        shown.card,
                        Modifier
                            .fillMaxWidth()
                            .padding(top = top)
                            .onSizeChanged { if (!view.revealed) frontHeight = it.height },
                        state = cardState,
                        hooks = hooks,
                    )
                }
            }
        }
    }
}

/** The shown card's actions: edit its note, bury it, suspend it. */
@Composable
private fun CardMenu(onEdit: () -> Unit, onBury: () -> Unit, onSuspend: () -> Unit, onDismiss: () -> Unit) {
    val c = LocalInzaColors.current
    Dialog(onDismissRequest = onDismiss) {
        val shape = RoundedCornerShape(InzaTokens.r4)
        Column(
            Modifier
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .shadow(12.dp, shape)
                .background(c.surface, shape)
                .border(1.dp, c.line, shape)
                .padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            T("This card", Type.heading, c.ink)
            T("Burying hides it until tomorrow. Suspending hides it until you unsuspend it in Browse.", Type.small, c.ink2)
            Spacer(Modifier.height(4.dp))
            ButtonRow {
                Btn("Edit note", onEdit, size = BtnSize.Sm, shortcut = "E")
                Btn("Bury", onBury, size = BtnSize.Sm)
                Btn("Suspend", onSuspend, size = BtnSize.Sm)
            }
        }
    }
}
