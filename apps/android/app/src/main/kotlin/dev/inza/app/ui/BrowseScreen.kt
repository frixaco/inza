package dev.inza.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.rememberCoroutineScope
import dev.inza.app.core.RecordStatus
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.DialogPanel
import dev.inza.app.ui.components.NumberField
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import dev.inza.cardview.theme.InzaTokens
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.core.CardRow
import dev.inza.app.core.Core
import dev.inza.app.core.Phase
import dev.inza.app.core.SearchCounts
import dev.inza.app.core.SearchQuery
import dev.inza.app.core.StateFilter
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.core.userMessage
import dev.inza.app.media.CardMediaRenderer
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.BadgeKind
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.DangerBtn
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Field
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Tabs
import dev.inza.app.ui.components.TwoPane
import dev.inza.app.ui.components.Type
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.model.PlayItem
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** The browser's tabs: the core's state filters. Every page of a search carries every tab's count. */
enum class BrowseTab(val label: String, val state: StateFilter?, val count: (SearchCounts) -> Int) {
    All("All", null, { it.all }),
    New("New", StateFilter.New, { it.new }),
    Learning("Learning", StateFilter.Learning, { it.learning }),
    Review("Review", StateFilter.Review, { it.review }),
    Suspended("Suspended", StateFilter.Suspended, { it.suspended }),

    /** Archived cards keep their schedule and history, out of study (DECK_DESIGN §11 Cards); they show only here. */
    Archived("Archived", StateFilter.Archived, { it.archived }),
}

/**
 * The matches of one search, read [PAGE_ROWS] at a time. The list has a
 * row for every match; a page is read when one of its rows comes near the
 * screen ([window]), and only the pages near the window (and the page of
 * the [pinned] row, the open card) stay in memory. After a change to the
 * account, the kept pages are read again, so the list updates in place.
 */
@Stable
class SearchResults(private val core: Core, private val query: SearchQuery) {
    private val pages = mutableStateMapOf<Int, List<CardRow>>()

    /** The number of matches; null until the first page is read. */
    var total by mutableStateOf<Int?>(null)
        private set
    var counts by mutableStateOf<SearchCounts?>(null)
        private set
    var error by mutableStateOf<UserError?>(null)
        private set

    /** The rows the list shows now, set by the list. */
    var window by mutableStateOf(0..0)

    /** The index of the open card, whose page stays. */
    var pinned: Int? = null

    private val lock = Mutex()
    private var revision = -1L

    /** The row at [index], or null while its page is not read. */
    operator fun get(index: Int): CardRow? = pages[index / PAGE_ROWS]?.getOrNull(index % PAGE_ROWS)

    /** A row with [cardId] in the pages read; null when it is not there (it no longer matches, or its page is not read). */
    fun find(cardId: String): CardRow? = pages.values.firstNotNullOfOrNull { page -> page.firstOrNull { it.cardId == cardId } }

    /** Reads the pages of [window] (and the rows just past it) that are missing, or every kept page when [revision] is newer than them. */
    suspend fun load(window: IntRange, revision: Long) = lock.withLock {
        val wanted = (window.first - PREFETCH_ROWS).coerceAtLeast(0) / PAGE_ROWS..(window.last + PREFETCH_ROWS) / PAGE_ROWS
        val keep = (wanted.first - 1)..(wanted.last + 1)
        val pin = pinned?.div(PAGE_ROWS)
        pages.keys.retainAll { it in keep || it == pin }
        val stale = revision != this.revision
        val read = if (stale) (wanted + pages.keys).toSortedSet() else wanted.filter { it !in pages }
        for (n in read) {
            // Past the last match: nothing to read, and pages kept there are stale. The first page is always read, for the counts.
            if (n > 0 && n * PAGE_ROWS >= (total ?: 0)) {
                pages.keys.removeAll { it >= n }
                break
            }
            try {
                val page = core.search(query.copy(offset = n * PAGE_ROWS, limit = PAGE_ROWS))
                pages[n] = page.rows
                total = page.total
                counts = page.counts
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
                return@withLock
            }
        }
        this.revision = revision
    }

    companion object {
        const val PAGE_ROWS = 200

        /** Rows below and above the screen whose pages are read before they show. */
        const val PREFETCH_ROWS = 60
    }
}

/**
 * Cards with a text search and state tabs. A card opens its preview and
 * actions (beside the list on tablets); Select marks several cards for the
 * actions of Anki's browser: suspend, set due date, reposition, forget.
 */
@Composable
fun BrowseScreen(ctx: ScreenContext, deckId: String?) {
    val core = ctx.graph.core
    var text by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    var tab by remember { mutableIntStateOf(0) }
    var selected by remember { mutableStateOf<String?>(null) }
    // The marked cards by ID while selecting, null otherwise. A card stays marked when its page leaves memory.
    var marked by remember { mutableStateOf<Map<String, CardRow>?>(null) }
    val archived = BrowseTab.entries[tab] == BrowseTab.Archived
    LaunchedEffect(text) {
        delay(200) // Let typing settle before searching.
        query = text.trim()
    }
    val results = remember(deckId, query, tab) {
        SearchResults(core, SearchQuery(deck = deckId, text = query.ifEmpty { null }, state = BrowseTab.entries[tab].state))
    }
    // Here, not in the list: a phone shows the open card instead of the list, and a change to it must still read the pages again.
    val revision by core.changes.collectAsState()
    LaunchedEffect(results, revision) {
        snapshotFlow { results.window }.conflate().collect { results.load(it, revision) }
    }
    val deckTitle by core.observe(deckId) { deckId?.let { deck(it).title } }
    // The open card as the last read shows it; a card that left the matches (deleted, or another search) closes.
    val current = selected?.let(results::find)
    fun open(index: Int, row: CardRow) {
        val m = marked
        if (m != null) {
            marked = if (row.cardId in m) m - row.cardId else m + (row.cardId to row)
            return
        }
        results.pinned = index
        selected = row.cardId
    }
    fun close() {
        results.pinned = null
        selected = null
    }

    // Here, so the list keeps its place while a phone shows a card instead of it.
    val listState = remember(results) { LazyListState() }
    val list = @Composable {
        BrowseList(
            text = text,
            onText = { text = it },
            tab = tab,
            onTab = {
                tab = it
                marked = null
            },
            counts = BrowseTab.entries.map { t -> results.counts?.let(t.count) },
            total = results.total,
            row = results::get,
            error = results.error,
            selected = current?.cardId,
            onSelect = ::open,
            state = listState,
            marked = marked?.keys,
            actions = marked?.let { m -> { MarkedActions(ctx, m.values.toList()) { marked = null } } },
        )
        LaunchedEffect(results) {
            snapshotFlow { listState.layoutInfo.visibleItemsInfo.let { (it.firstOrNull()?.index ?: 0)..(it.lastOrNull()?.index ?: 0) } }
                .collect { results.window = it }
        }
    }
    val m = marked
    val title = when {
        m != null -> if (m.isEmpty()) "Select cards" else "${number(m.size)} selected"
        else -> deckTitle.value?.let { "Browse · $it" } ?: "Browse"
    }
    val selectAction: @Composable RowScope.() -> Unit = {
        when {
            m != null -> Btn("Done", { marked = null }, kind = BtnKind.Ghost, size = BtnSize.Sm)
            !archived -> Btn("Select", { close(); marked = emptyMap() }, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
    }
    if (m != null) BackHandler { marked = null }
    if (ctx.wide) {
        Screen(title, ctx.nav::pop, "browse", actions = selectAction) {
            TwoPane(
                listWidth = 440.dp,
                list = { list() },
                detail = {
                    if (current == null) EmptyState("Choose a card", "Its answer side shows here, with what you can do with it.")
                    else CardDetail(ctx, current)
                },
            )
        }
    } else if (current == null) {
        Screen(title, ctx.nav::pop, "browse", actions = selectAction) { list() }
    } else {
        BackHandler(onBack = ::close)
        Screen(current.sortField.ifBlank { "Card" }, ::close, "browse-card", backLabel = "Cards") {
            CardDetail(ctx, current)
        }
    }
}

/** The search field, the tabs, and a row for each of [total] matches; a row whose page is not read yet is blank. */
@Composable
fun BrowseList(
    text: String,
    onText: (String) -> Unit,
    tab: Int,
    onTab: (Int) -> Unit,
    counts: List<Int?>,
    total: Int?,
    row: (Int) -> CardRow?,
    error: UserError?,
    selected: String?,
    onSelect: (Int, CardRow) -> Unit,
    state: LazyListState = rememberLazyListState(),
    /** The marked cards while selecting; null when not selecting. */
    marked: Set<String>? = null,
    /** What can be done to the marked cards, above the list. */
    actions: (@Composable () -> Unit)? = null,
) {
    Column(Modifier.fillMaxSize()) {
        Centered {
            Field(text, onText, "Search cards", Modifier.fillMaxWidth(), imeAction = ImeAction.Search)
            Spacer(Modifier.height(4.dp))
            Tabs(BrowseTab.entries.mapIndexed { i, t -> t.label to counts[i]?.let(::number) }, tab, onTab)
            error?.let { ErrorText(it, Modifier.padding(vertical = 8.dp)) }
            if (tab == BrowseTab.Archived.ordinal && total != 0) {
                T("Archived cards keep their schedule and history. Restore a card's note to study it again.", Type.small, LocalInzaColors.current.ink3, Modifier.padding(vertical = 8.dp))
            }
            actions?.invoke()
        }
        when (total) {
            null -> {}
            0 -> EmptyState(if (text.isBlank()) "No cards here" else "No cards match", if (text.isBlank()) null else "The search looks in every field of a note.")
            else -> LazyColumn(Modifier.fillMaxSize().testTag("browse-list"), state) {
                // Keyed by position: while pages are read again, one card can briefly show at two positions.
                items(total) { i ->
                    val r = row(i)
                    Centered {
                        if (r == null) RowPlaceholder() else BrowseRow(r, r.cardId == selected, marked?.let { r.cardId in it }) { onSelect(i, r) }
                    }
                }
                item { Spacer(Modifier.height(32.dp)) }
            }
        }
    }
}

/** A card; [marked] is its check while selecting, null otherwise. */
@Composable
private fun BrowseRow(row: CardRow, selected: Boolean, marked: Boolean?, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    val tap = if (marked == null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier.toggleable(marked, role = Role.Checkbox) { onClick() }
    Row(
        Modifier
            .fillMaxWidth()
            .background(if (selected || marked == true) c.hover else Color.Transparent)
            .then(tap)
            .heightIn(min = ROW_HEIGHT)
            .padding(vertical = 8.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (marked != null) Check(marked)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(row.sortField.ifBlank { row.noteKey }, TextStyle(fontFamily = InzaFonts.card, fontSize = 17.sp, lineHeight = 24.sp), c.ink, maxLines = 1)
            T(listOfNotNull(row.noteKey.substringAfter(':'), row.variant.ifEmpty { null }, row.tags.takeIf { it.isNotEmpty() }?.joinToString(" ")).joinToString(" · "), Type.meta, c.ink3, maxLines = 1)
        }
        RowBadge(row)
    }
    Divider()
}

/** A row whose page is still being read: the row's height, so the list does not jump when it arrives. */
@Composable
private fun RowPlaceholder() {
    Box(Modifier.fillMaxWidth().heightIn(min = ROW_HEIGHT))
    Divider()
}

private val ROW_HEIGHT = 60.dp

@Composable
private fun RowBadge(row: CardRow) = when {
    row.status == RecordStatus.Archived -> Badge("archived", BadgeKind.Suspended)
    row.suspended -> Badge("suspended", BadgeKind.Suspended)
    row.buried -> Badge("buried", BadgeKind.Suspended)
    row.phase == Phase.New -> Badge("new", BadgeKind.New)
    row.phase == Phase.Learning || row.phase == Phase.Relearning -> Badge("learning", BadgeKind.Learn)
    else -> Badge(daysLabel(row.intervalDays), BadgeKind.Review)
}

/** A card's answer side, read only, with what can be done to it. */
@Composable
private fun CardDetail(ctx: ScreenContext, row: CardRow) {
    val c = LocalInzaColors.current
    val graph = ctx.graph
    val core = graph.core
    val revision by core.changes.collectAsState()
    val loaded by core.observe(row.cardId) { show(row.cardId, back = true) }
    // In the graph's scope: a delete closes this panel before it is announced.
    fun act(done: String, block: suspend () -> Unit) {
        graph.scope.launch {
            try {
                block()
                ctx.notifyUndoable(done)
            } catch (e: Exception) {
                ctx.notify(e.userMessage())
            }
        }
    }
    val cards = listOf(row.cardId)
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Column(Modifier.widthIn(max = 760.dp).fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            loaded.error?.let { ErrorText(it) }
            val shown = loaded.value ?: return@Column
            T(
                listOf(shown.deckTitle, count(row.reps, "review"), count(row.lapses, "lapse")).joinToString(" · "),
                Type.meta,
                c.ink3,
            )
            val hooks = remember(shown, revision) {
                CardViewHooks(
                    media = CardMediaRenderer(graph.media, shown.media, graph.playback, revision),
                    math = graph.math,
                    onPlay = { slot -> graph.playback.play(listOf(PlayItem(slot.key, slot.kind, slot.src)), shown.media) },
                    comparer = graph.previewHooks.comparer,
                )
            }
            CardSurface(Modifier.fillMaxWidth()) { CardView(shown.card, Modifier.fillMaxWidth(), hooks = hooks) }
            if (row.status == RecordStatus.Archived) {
                T("This card is in the archive with its schedule and history. Restoring its note brings it back to study.", Type.small, c.ink3)
                Btn("Restore note", { act("Restored the note.") { core.restoreNote(row.noteKey) } }, size = BtnSize.Sm)
                return@Column
            }
            ButtonRow {
                Btn("Edit note", { ctx.nav.push(Route.EditNote(row.noteKey)) }, size = BtnSize.Sm)
                if (row.suspended) {
                    Btn("Unsuspend", { act("Unsuspended.") { core.suspendCards(cards, false) } }, size = BtnSize.Sm)
                } else {
                    Btn("Suspend", { act("Suspended.") { core.suspendCards(cards, true) } }, size = BtnSize.Sm)
                }
                if (row.buried) Btn("Unbury", { act("Unburied.") { core.unbury(cards) } }, size = BtnSize.Sm)
                if (row.phase != Phase.New) Btn("Forget", { act("The card is new again.") { core.forget(cards) } }, size = BtnSize.Sm)
            }
            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                DangerBtn("Delete note", "Delete the note and its cards?", { act("Deleted the note.") { core.deleteNote(row.noteKey) } }, size = BtnSize.Sm)
            }
        }
    }
}

/** A check box for a marked row (the row is the control). */
@Composable
private fun Check(on: Boolean) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r1)
    Box(
        Modifier.size(20.dp).background(if (on) c.ink else c.surface, shape).border(1.dp, if (on) c.ink else c.lineStrong, shape),
        contentAlignment = Alignment.Center,
    ) {
        if (on) T("✓", Type.legend.copy(fontSize = 14.sp, lineHeight = 14.sp), c.bg)
    }
}

private enum class Form { Due, Position, Forget }

/** What can be done to the marked cards (core `suspend`, `set_due`, `reposition`, `forget`); Reposition only when all are new. */
@Composable
private fun MarkedActions(ctx: ScreenContext, rows: List<CardRow>, done: () -> Unit) {
    val core = ctx.graph.core
    val ids = rows.map { it.cardId }
    val anySuspended = rows.any { it.suspended }
    val allNew = rows.isNotEmpty() && rows.all { it.phase == Phase.New }
    var form by remember { mutableStateOf<Form?>(null) }
    var error by remember { mutableStateOf<UserError?>(null) }
    val scope = rememberCoroutineScope()
    fun run(said: String, block: suspend () -> Unit) {
        scope.launch {
            try {
                block()
                form = null
                done()
                ctx.notifyUndoable(said)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            }
        }
    }
    val n = count(rows.size, "card")
    ButtonRow(Modifier.padding(vertical = 4.dp)) {
        Btn(if (anySuspended) "Unsuspend" else "Suspend", {
            run(if (anySuspended) "Unsuspended $n." else "Suspended $n.") { core.suspendCards(ids, !anySuspended) }
        }, size = BtnSize.Sm, enabled = rows.isNotEmpty())
        Btn("Set due date", { form = Form.Due }, size = BtnSize.Sm, enabled = rows.isNotEmpty())
        Btn("Reposition", { form = Form.Position }, size = BtnSize.Sm, enabled = allNew)
        Btn("Forget", { form = Form.Forget }, size = BtnSize.Sm, enabled = rows.isNotEmpty())
    }
    if (rows.isNotEmpty() && !allNew) T("Only new cards have a position to change.", Type.meta, LocalInzaColors.current.ink3)
    error?.let { ErrorText(it, Modifier.padding(vertical = 4.dp)) }
    when (form) {
        Form.Due -> DueForm({ form = null }) { min, max, reset -> run("Set the due date of $n.") { core.setDue(ids, min, max, reset) } }
        Form.Position -> PositionForm({ form = null }) { start, step, random, shift -> run("Repositioned $n.") { core.reposition(ids, start - 1, step, random, shift) } }
        Form.Forget -> ForgetForm(n, { form = null }) { reset -> run("Forgot $n.") { core.forget(ids, reset) } }
        null -> {}
    }
}

/** A dialog with a title, its fields, and an apply button. */
@Composable
private fun FormDialog(title: String, apply: String, onDismiss: () -> Unit, onApply: () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalInzaColors.current
    DialogPanel(onDismiss, Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        T(title, Type.heading, c.ink)
        content()
        ButtonRow {
            Btn(apply, onApply, kind = BtnKind.Solid, size = BtnSize.Sm)
            Btn("Cancel", onDismiss, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
    }
}

@Composable
private fun DueForm(onDismiss: () -> Unit, onApply: (Int, Int, Boolean) -> Unit) {
    var min by remember { mutableIntStateOf(1) }
    var max by remember { mutableIntStateOf(1) }
    var reset by remember { mutableStateOf(false) }
    FormDialog("Set due date", "Set due date", onDismiss, { onApply(minOf(min, max), maxOf(min, max), reset) }) {
        SettingRow("Due in at least", "0 is today.") { NumberField(min, { min = it!! }, 0..36_500, "days", "Due in at least, days") }
        SettingRow("Due in at most", "A random day in between.") { NumberField(max, { max = it!! }, 0..36_500, "days", "Due in at most, days") }
        SettingRow("Also set the interval") { Switch(reset, { reset = it }, "Also set the interval") }
    }
}

@Composable
private fun PositionForm(onDismiss: () -> Unit, onApply: (Int, Int, Boolean, Boolean) -> Unit) {
    var start by remember { mutableIntStateOf(1) }
    var step by remember { mutableIntStateOf(1) }
    var random by remember { mutableStateOf(false) }
    var shift by remember { mutableStateOf(false) }
    FormDialog("Reposition", "Reposition", onDismiss, { onApply(start, step, random, shift) }) {
        SettingRow("Start at") { NumberField(start, { start = it!! }, 1..1_000_000, null, "Start position") }
        SettingRow("Step") { NumberField(step, { step = it!! }, 1..10_000, null, "Step") }
        SettingRow("Randomize order") { Switch(random, { random = it }, "Randomize order") }
        SettingRow("Shift other new cards") { Switch(shift, { shift = it }, "Shift other new cards") }
    }
}

@Composable
private fun ForgetForm(cards: String, onDismiss: () -> Unit, onApply: (Boolean) -> Unit) {
    var reset by remember { mutableStateOf(false) }
    FormDialog("Forget $cards", "Forget $cards", onDismiss, { onApply(reset) }) {
        T("The cards become new again. Their review history stays.", Type.small, LocalInzaColors.current.ink2)
        SettingRow("Also reset the review and lapse counts") { Switch(reset, { reset = it }, "Also reset the review and lapse counts") }
    }
}
