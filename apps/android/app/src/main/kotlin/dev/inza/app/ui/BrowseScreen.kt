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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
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
import dev.inza.app.core.Phase
import dev.inza.app.core.SearchCounts
import dev.inza.app.core.SearchQuery
import dev.inza.app.core.StateFilter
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
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The browser's tabs: the core's state filters. One search reads the tab's first page and every tab's count. */
enum class BrowseTab(val label: String, val state: StateFilter?, val count: (SearchCounts) -> Int) {
    All("All", null, { it.all }),
    New("New", StateFilter.New, { it.new }),
    Learning("Learning", StateFilter.Learning, { it.learning }),
    Review("Review", StateFilter.Review, { it.review }),
    Suspended("Suspended", StateFilter.Suspended, { it.suspended }),
}

/** Rows read and shown at once; the search narrows the rest. */
private const val SHOWN = 500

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
    val page by core.observe(deckId, query, tab) {
        search(SearchQuery(deck = deckId, text = query.ifEmpty { null }, state = BrowseTab.entries[tab].state, limit = SHOWN))
    }
    val deckTitle by core.observe(deckId) { deckId?.let { deck(it).title } }
    val shown = page.value?.rows
    // A card that left the result (deleted, or another search) leaves the preview.
    val current = selected?.let { id -> shown?.firstOrNull { it.cardId == id } }

    val list = @Composable {
        BrowseList(
            text = text,
            onText = { text = it },
            tab = tab,
            onTab = { tab = it },
            counts = BrowseTab.entries.map { t -> page.value?.counts?.let(t.count) },
            rows = shown,
            error = page.error?.message,
            selected = current?.cardId,
            onSelect = { selected = it.cardId },
        )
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
        BackHandler { selected = null }
        Screen(current.sortField.ifBlank { "Card" }, { selected = null }, "browse-card", backLabel = "Cards") {
            CardDetail(ctx, current)
        }
    }
}

@Composable
fun BrowseList(
    text: String,
    onText: (String) -> Unit,
    tab: Int,
    onTab: (Int) -> Unit,
    counts: List<Int?>,
    rows: List<CardRow>?,
    error: String?,
    selected: String?,
    onSelect: (CardRow) -> Unit,
) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxSize()) {
        Centered {
            Field(text, onText, "Search cards", Modifier.fillMaxWidth(), imeAction = ImeAction.Search)
            Spacer(Modifier.height(4.dp))
            Tabs(BrowseTab.entries.mapIndexed { i, t -> t.label to counts[i]?.let(::number) }, tab, onTab)
            error?.let { T(it, Type.small, c.againInk, Modifier.padding(vertical = 8.dp)) }
        }
        when {
            rows == null -> {}
            rows.isEmpty() -> EmptyState(if (text.isBlank()) "No cards here" else "No cards match", if (text.isBlank()) null else "The search looks in every field of a note.")
            else -> LazyColumn(Modifier.fillMaxSize().testTag("browse-list")) {
                items(rows, key = { it.cardId }) { row ->
                    Centered { BrowseRow(row, row.cardId == selected) { onSelect(row) } }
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
            .heightIn(min = 60.dp)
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
    val scope = rememberCoroutineScope()
    val revision by graph.core.changes.collectAsState()
    val loaded by graph.core.observe(row.cardId) { show(row.cardId, back = true) }
    fun act(done: String, block: suspend () -> Unit) {
        scope.launch {
            try {
                block()
                ctx.notify(Notice(done, "Undo" to { graph.scope.launch { runCatching { graph.core.undo() } } }))
            } catch (e: Exception) {
                ctx.notify(e.userMessage())
            }
        }
    }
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
                    Btn("Unsuspend", { act("Unsuspended.") { graph.core.suspendCards(listOf(row.cardId), false) } }, size = BtnSize.Sm)
                } else {
                    Btn("Suspend", { act("Suspended.") { graph.core.suspendCards(listOf(row.cardId), true) } }, size = BtnSize.Sm)
                }
                if (row.buried) Btn("Unbury", { act("Unburied.") { graph.core.unbury(listOf(row.cardId)) } }, size = BtnSize.Sm)
                if (row.phase != Phase.New) Btn("Forget", { act("The card is new again.") { graph.core.forget(listOf(row.cardId)) } }, size = BtnSize.Sm)
            }
            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                DangerBtn("Delete note", "Delete the note and its cards?", { act("Deleted the note.") { graph.core.deleteNote(row.noteKey) } }, size = BtnSize.Sm)
            }
        }
    }
}
