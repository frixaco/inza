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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.core.DueCounts
import dev.inza.app.core.ShownCard
import dev.inza.app.core.StoreMediaRenderer
import dev.inza.app.core.intervalLabel
import dev.inza.app.core.userMessage
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.CardViewState
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.launch

/** The study session of one deck. */
class StudySession(private val services: Services, private val deckId: String) {
    var counts by mutableStateOf(DueCounts())
    /** The queue of the shown card: 0 new, 1 learning, 2 review; -1 unknown. */
    var currentQueue by mutableStateOf(-1)
    var shown by mutableStateOf<ShownCard?>(null)
    var revealed by mutableStateOf(false)
    var intervals by mutableStateOf<List<String?>>(emptyList())
    var finished by mutableStateOf(false)
    var canUndo by mutableStateOf(false)
    var message by mutableStateOf<String?>(null)
    var busy by mutableStateOf(false)
    var cardState by mutableStateOf(CardViewState())
    private var shownAt = 0L

    private val core get() = services.core

    suspend fun load(cardId: String? = null) {
        val queue = core.queue(deckId)
        counts = queue.counts
        val id = cardId ?: core.nextCard(deckId)
        currentQueue = when ((queue.learning + queue.main).firstOrNull { it.cardId == id }?.kind) {
            "new" -> 0
            "learning", "interday_learning" -> 1
            "review" -> 2
            else -> -1
        }
        canUndo = core.undoLabel() != null
        revealed = false
        intervals = emptyList()
        if (id == null) {
            shown = null
            finished = true
            services.player.stop()
            return
        }
        finished = false
        val card = core.show(id, back = false)
        cardState = CardViewState()
        shown = card
        shownAt = System.currentTimeMillis()
        if (card.autoplay) services.player.play(card.card.autoplay, card.media)
    }

    suspend fun reveal() {
        val front = shown ?: return
        if (revealed) return
        val back = core.show(front.cardId, back = true)
        val answers = core.previewAnswers(front.cardId)
        val now = System.currentTimeMillis()
        intervals = (1..4).map { intervalLabel(answers.byGrade(it).schedule, now) }
        shown = back
        revealed = true
        if (back.autoplay) services.player.play(back.card.autoplay, back.media)
    }

    suspend fun grade(grade: Int) {
        val card = shown ?: return
        if (!revealed) return
        val result = core.answer(card.cardId, grade, System.currentTimeMillis() - shownAt, deckId)
        message = when {
            result.suspended -> "Leech: the card is suspended."
            result.leeched -> "Leech: the note is tagged leech."
            else -> null
        }
        services.changed()
        load(result.next?.cardId)
    }

    suspend fun undo() {
        val label = core.undo()
        message = "Undone: $label"
        services.changed()
        load()
    }
}

@Composable
fun StudyScreen(services: Services, deckId: String, title: String, onBack: (() -> Unit)?, wide: Boolean) {
    val scope = rememberCoroutineScope()
    val session = remember(deckId) { StudySession(services, deckId) }
    val focus = remember { FocusRequester() }
    fun act(block: suspend StudySession.() -> Unit) {
        if (session.busy) return
        scope.launch {
            session.busy = true
            try {
                session.block()
            } catch (e: Exception) {
                session.message = e.userMessage()
            } finally {
                session.busy = false
            }
        }
    }
    LaunchedEffect(deckId) {
        try {
            session.load()
        } catch (e: Exception) {
            session.message = e.userMessage()
        }
        runCatching { focus.requestFocus() }
    }
    DisposableEffect(deckId) { onDispose { services.player.stop() } }
    val shown = session.shown
    val hooks = remember(shown) {
        CardViewHooks(
            media = if (shown != null) StoreMediaRenderer(services.core, shown.media) else dev.inza.cardview.PlaceholderMediaRenderer,
            math = services.math,
            onPlay = { slot -> scope.launch { shown?.let { services.player.play(slot, it.media) } } },
            comparer = CoreTypedComparer,
        )
    }
    StudyContent(
        title = title,
        counts = session.counts,
        currentQueue = session.currentQueue,
        shown = shown,
        cardState = session.cardState,
        hooks = hooks,
        revealed = session.revealed,
        intervals = session.intervals,
        finished = session.finished,
        canUndo = session.canUndo,
        message = session.message,
        wide = wide,
        onBack = onBack,
        onReveal = { act { reveal() } },
        onGrade = { g -> act { grade(g) } },
        onUndo = { act { undo() } },
        onReplay = { shown?.let { s -> scope.launch { services.player.play(s.card.autoplay, s.media) } } },
        modifier = Modifier
            .focusRequester(focus)
            .focusable()
            .onPreviewKeyEvent { e ->
                if (e.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                when {
                    e.key == Key.Spacebar || e.key == Key.Enter -> { if (!session.revealed) act { reveal() } else act { grade(3) }; true }
                    session.revealed && e.key == Key.One -> { act { grade(1) }; true }
                    session.revealed && e.key == Key.Two -> { act { grade(2) }; true }
                    session.revealed && e.key == Key.Three -> { act { grade(3) }; true }
                    session.revealed && e.key == Key.Four -> { act { grade(4) }; true }
                    e.key == Key.Z && e.isCtrlPressed -> { act { undo() }; true }
                    else -> false
                }
            },
    )
}

private val CardMinHeight = 360.dp

@Composable
fun StudyContent(
    title: String,
    counts: DueCounts,
    currentQueue: Int,
    shown: ShownCard?,
    cardState: CardViewState,
    hooks: CardViewHooks,
    revealed: Boolean,
    intervals: List<String?>,
    finished: Boolean,
    canUndo: Boolean,
    message: String?,
    wide: Boolean,
    onBack: (() -> Unit)?,
    onReveal: () -> Unit,
    onGrade: (Int) -> Unit,
    onUndo: () -> Unit,
    onReplay: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = LocalInzaColors.current
    val maxCard: Dp = if (wide) 760.dp else 640.dp
    Column(modifier.fillMaxSize().imePadding().testTag("study")) {
        TopBar(title, onBack, backLabel = "Decks") {
            if (shown?.card?.autoplay?.isNotEmpty() == true) Btn("Replay", onReplay, kind = BtnKind.Ghost, size = BtnSize.Sm)
            Btn("Undo", onUndo, kind = BtnKind.Ghost, size = BtnSize.Sm, enabled = canUndo)
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            CountsRow(counts, cell = 64.dp, size = 20f, current = if (shown != null) currentQueue else -1)
        }
        if (message != null) {
            T(message, Type.small, c.ink3, Modifier.fillMaxWidth().padding(horizontal = 16.dp), align = androidx.compose.ui.text.style.TextAlign.Center)
        }
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
            when {
                finished -> Column(
                    Modifier.fillMaxSize().padding(24.dp),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    T("Nothing due.", Type.title, c.ink)
                    Spacer(Modifier.height(8.dp))
                    T("You studied every card due in this deck today.", Type.body, c.ink2, align = androidx.compose.ui.text.style.TextAlign.Center)
                    if (onBack != null) {
                        Spacer(Modifier.height(24.dp))
                        Btn("Back to decks", onBack)
                    }
                }
                shown != null -> Column(
                    Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 12.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    // The face never moves on the reveal: the back starts where the centered front was.
                    var frontHeight by remember(shown.cardId) { mutableStateOf<Int?>(null) }
                    val density = LocalDensity.current
                    val inner = CardMinHeight - 64.dp // CardSurface's vertical padding
                    val top = if (revealed) frontHeight?.let { with(density) { ((inner - it.toDp()) / 2).coerceAtLeast(0.dp) } } ?: 0.dp else 0.dp
                    CardSurface(
                        Modifier.widthIn(max = maxCard).fillMaxWidth().testTag("card"),
                        minHeight = CardMinHeight,
                        contentAlignment = if (revealed) Alignment.TopCenter else Alignment.Center,
                    ) {
                        CardView(
                            shown.card,
                            Modifier
                                .fillMaxWidth()
                                .padding(top = top)
                                .onSizeChanged { if (!revealed) frontHeight = it.height },
                            state = cardState,
                            hooks = hooks,
                        )
                    }
                }
            }
        }
        if (shown != null && !finished) {
            Box(
                Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                if (revealed) {
                    GradeBar(intervals, onGrade, Modifier.widthIn(max = maxCard).testTag("grades"), showKeys = wide)
                } else {
                    Btn(
                        "Show answer",
                        onReveal,
                        Modifier.widthIn(min = 320.dp, max = maxCard).fillMaxWidth().testTag("reveal"),
                        kind = BtnKind.Solid,
                        size = BtnSize.Xl,
                        trailing = if (wide) "Space" else null,
                    )
                }
            }
        }
    }
}
