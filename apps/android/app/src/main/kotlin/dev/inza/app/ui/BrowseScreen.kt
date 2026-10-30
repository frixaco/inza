package dev.inza.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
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

/** Cards with a text search and state tabs. A card opens its preview and actions (beside the list on tablets). */
@Composable
fun BrowseScreen(ctx: ScreenContext, deckId: String?) {
    val core = ctx.graph.core
    var text by remember { mutableStateOf("") }
    var query by remember { mutableStateOf("") }
    var tab by remember { mutableIntStateOf(0) }
    var selected by remember { mutableStateOf<String?>(null) }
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
            onTab = { tab = it },
            counts = BrowseTab.entries.map { t -> results.counts?.let(t.count) },
            total = results.total,
            row = results::get,
            error = results.error,
            selected = current?.cardId,
            onSelect = ::open,
            state = listState,
        )
        LaunchedEffect(results) {
            snapshotFlow { listState.layoutInfo.visibleItemsInfo.let { (it.firstOrNull()?.index ?: 0)..(it.lastOrNull()?.index ?: 0) } }
                .collect { results.window = it }
        }
    }
    val title = deckTitle.value?.let { "Browse · $it" } ?: "Browse"
    if (ctx.wide) {
        Screen(title, ctx.nav::pop, "browse") {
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
        Screen(title, ctx.nav::pop, "browse") { list() }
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
) {
    Column(Modifier.fillMaxSize()) {
        Centered {
            Field(text, onText, "Search cards", Modifier.fillMaxWidth(), imeAction = ImeAction.Search)
            Spacer(Modifier.height(4.dp))
            Tabs(BrowseTab.entries.mapIndexed { i, t -> t.label to counts[i]?.let(::number) }, tab, onTab)
            error?.let { ErrorText(it, Modifier.padding(vertical = 8.dp)) }
        }
        when (total) {
            null -> {}
            0 -> EmptyState(if (text.isBlank()) "No cards here" else "No cards match", if (text.isBlank()) null else "The search looks in every field of a note.")
            else -> LazyColumn(Modifier.fillMaxSize().testTag("browse-list"), state) {
                // Keyed by position: while pages are read again, one card can briefly show at two positions.
                items(total) { i ->
                    val r = row(i)
                    Centered {
                        if (r == null) RowPlaceholder() else BrowseRow(r, r.cardId == selected) { onSelect(i, r) }
                    }
                }
                item { Spacer(Modifier.height(32.dp)) }
            }
        }
    }
}

@Composable
private fun BrowseRow(row: CardRow, selected: Boolean, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    Row(
        Modifier
            .fillMaxWidth()
            .background(if (selected) c.hover else Color.Transparent)
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = ROW_HEIGHT)
            .padding(vertical = 8.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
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
