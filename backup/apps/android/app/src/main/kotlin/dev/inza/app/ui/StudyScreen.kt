package dev.inza.app.ui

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
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.text.BasicText
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import dev.inza.app.ui.components.DismissibleNotice
import dev.inza.app.ui.components.Meter
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.core.DueCounts
import dev.inza.app.core.Grade
import dev.inza.app.core.QueueKind
import dev.inza.app.core.UserError
import dev.inza.app.media.CardMediaRenderer
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.BadgeKind
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.CountsRow
import dev.inza.app.ui.components.DialogPanel
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.GradeBar
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.TopBar
import dev.inza.app.ui.components.Type
import dev.inza.app.ui.components.keepClearOfNotices
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.PlayItem
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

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
        grade = { g -> scope.launch { session.grade(g) } },
        undo = { scope.launch { session.undo() } },
        replay = session::replay,
        menu = { menu = true },
        dismissNotice = session::dismissNotice,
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
        answered = session.answeredCount,
        undoLabel = session.undoLabel,
        notice = session.notice,
        pressed = session.pressed,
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
    val dismissNotice: () -> Unit = {},
)

/** The undo button for a core undo label: `Answer` → `Undo answer`. */
fun undoText(label: String): String = "Undo " + label.replaceFirstChar { it.lowercaseChar() }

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
    answered: Int,
    undoLabel: String?,
    notice: String?,
    pressed: Grade?,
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
        // On a phone, the card's bar names the deck and the top bar keeps its room for the tools.
        TopBar(title.takeIf { wide || card == null }, onBack, backLabel = "Decks") {
            if (card?.shown?.card?.autoplay?.isNotEmpty() == true) Btn("Replay", actions.replay, kind = BtnKind.Ghost, size = BtnSize.Sm, shortcut = "R")
            Btn(undoLabel?.let(::undoText) ?: "Undo", actions.undo, kind = BtnKind.Ghost, size = BtnSize.Sm, enabled = undoLabel != null, shortcut = "Z")
            if (card != null) Btn("More", actions.menu, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
        val current = when (card?.kind) {
            QueueKind.New -> 0
            QueueKind.Learning, QueueKind.InterdayLearning -> 1
            QueueKind.Review -> 2
            null -> -1
        }
        if (card != null) SessionBar(answered, counts, current, Modifier.widthIn(max = maxCard + 32.dp).fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp).align(Alignment.CenterHorizontally))
        if (error != null) ErrorText(error, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp))
        if (notice != null) {
            DismissibleNotice(notice, actions.dismissNotice, Modifier.widthIn(max = maxCard + 32.dp).fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp).align(Alignment.CenterHorizontally))
        }
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            when (view) {
                StudyView.Loading -> {}
                StudyView.Done -> EmptyState(
                    "Done for today",
                    sessionLine(answered) + "Every card due in this deck today is studied. New reviews come tomorrow.",
                    action = onBack?.let { back -> { Btn("Back to decks", back, kind = BtnKind.Solid) } },
                )
                is StudyView.Waiting -> EmptyState(
                    "Learning cards come back ${inLabel(view.atMs, rememberClock())}",
                    sessionLine(answered) + "They show here by themselves. Nothing else is due in this deck today.",
                    action = onBack?.let { back -> { Btn("Back to decks", back, kind = BtnKind.Solid) } },
                )
                is StudyView.Card -> CardArea(view, cardState, hooks, maxCard)
            }
        }
        if (card != null) {
            Box(Modifier.fillMaxWidth().keepClearOfNotices().padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp), contentAlignment = Alignment.Center) {
                if (card.revealed) {
                    GradeBar(card.intervals, actions.grade, Modifier.widthIn(max = maxCard).testTag("grades"), pressed = pressed)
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

private fun sessionLine(answered: Int): String = if (answered == 0) "" else count(answered, "card") + " answered this session. "

/**
 * Answers so far of all the session will have, the cards left per queue
 * with the current one marked, and the session meter (design system B.5, B.6).
 */
@Composable
private fun SessionBar(answered: Int, counts: DueCounts, current: Int, modifier: Modifier) {
    val c = LocalInzaColors.current
    val all = answered + counts.total
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Bottom) {
            BasicText(
                buildAnnotatedString {
                    append(number(answered))
                    withStyle(SpanStyle(fontSize = 16.sp, fontWeight = FontWeight.Normal, color = c.ink3)) { append(" / ${number(all)}") }
                },
                Modifier.weight(1f).semantics { contentDescription = "${count(answered, "card")} of ${number(all)} answered" },
                style = Type.title.copy(fontWeight = FontWeight.SemiBold, letterSpacing = (-0.01).em, fontFeatureSettings = "tnum", color = c.ink),
                maxLines = 1,
            )
            CountsRow(counts, cell = 64.dp, fontSize = 20, current = current)
        }
        Meter(if (all == 0) 0f else answered.toFloat() / all)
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
    DialogPanel(onDismiss, Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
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
