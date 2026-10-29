package dev.inza.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.core.CardRow
import dev.inza.app.core.ShownCard
import dev.inza.app.core.StoreMediaRenderer
import dev.inza.app.core.daysLabel
import dev.inza.app.core.userMessage
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.delay

private val browseTabs = listOf("All" to null, "New" to "new", "Learning" to "learning", "Review" to "review", "Suspended" to "suspended")

/** Cards with a text search and state tabs; a card opens its preview (beside the list on tablets). */
@Composable
fun BrowseScreen(services: Services, deckId: String?, wide: Boolean, onBack: () -> Unit) {
    val c = LocalInzaColors.current
    var query by remember { mutableStateOf("") }
    var tab by remember { mutableIntStateOf(0) }
    var rows by remember { mutableStateOf<List<CardRow>?>(null) }
    var counts by remember { mutableStateOf<List<Int?>>(browseTabs.map { null }) }
    var error by remember { mutableStateOf<String?>(null) }
    var selected by remember { mutableStateOf<CardRow?>(null) }
    LaunchedEffect(query, tab, services.revision) {
        delay(150) // let typing settle
        try {
            rows = services.core.search(deckId, query, browseTabs[tab].second)
            counts = browseTabs.map { (_, state) -> services.core.search(deckId, query, state, limit = 0).size }
            error = null
        } catch (e: Exception) {
            error = e.userMessage()
        }
    }
    val list = @Composable { modifier: Modifier ->
        Column(modifier) {
            Centered(max = if (wide) 10_000.dp else 760.dp) {
                Field(query, { query = it }, "Search text", Modifier.fillMaxWidth())
                Spacer(Modifier.height(8.dp))
                Tabs(browseTabs.mapIndexed { i, (label, _) -> label to counts[i]?.let { "%,d".format(it) } }, tab, { tab = it })
                error?.let { T(it, Type.small, c.againInk) }
            }
            LazyColumn(Modifier.fillMaxSize()) {
                items(rows.orEmpty(), key = { it.cardId }) { row ->
                    Centered(max = if (wide) 10_000.dp else 760.dp) {
                        BrowseRow(row, row.cardId == selected?.cardId) { selected = row }
                    }
                }
                if (rows?.isEmpty() == true) item { Centered { Spacer(Modifier.height(24.dp)); T("No cards match.", Type.body, c.ink3) } }
            }
        }
    }
    Column(Modifier.fillMaxSize().testTag("browse")) {
        TopBar("Browse", onBack)
        if (wide) {
            Row(Modifier.fillMaxSize()) {
                list(Modifier.width(420.dp).fillMaxHeight())
                Box(Modifier.width(1.dp).fillMaxHeight().background(c.line))
                Box(Modifier.weight(1f).fillMaxHeight()) {
                    selected?.let { CardPreview(services, it) } ?: Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        T("Choose a card to preview it.", Type.body, c.ink3)
                    }
                }
            }
        } else {
            val s = selected
            if (s == null) list(Modifier.fillMaxSize()) else Column {
                Btn("‹  Cards", { selected = null }, Modifier.padding(horizontal = 8.dp), kind = BtnKind.Ghost, size = BtnSize.Sm)
                CardPreview(services, s)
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
            .background(if (selected) c.hover else androidx.compose.ui.graphics.Color.Transparent)
            .clickable(onClick = onClick)
            .heightIn(min = 56.dp)
            .padding(vertical = 8.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            T(row.sortField.ifBlank { row.noteKey }, TextStyle(fontFamily = InzaFonts.card, fontSize = 17.sp, lineHeight = 24.sp), c.ink, maxLines = 1)
            T(listOf(row.noteKey.substringAfter(':'), row.variant.ifEmpty { "forward" }, row.noteType).joinToString(" · "), Type.meta, c.ink3, maxLines = 1)
        }
        when {
            row.suspended -> Badge("suspended", BadgeKind.Suspended)
            row.phase == "new" -> Badge("new", BadgeKind.New)
            row.phase == "learning" || row.phase == "relearning" -> Badge("learning", BadgeKind.Learn)
            else -> Badge(daysLabel(row.intervalDays), BadgeKind.Review)
        }
    }
    Divider()
}

/** A card's back (front and answer), read only. */
@Composable
private fun CardPreview(services: Services, row: CardRow) {
    val c = LocalInzaColors.current
    var shown by remember(row.cardId) { mutableStateOf<ShownCard?>(null) }
    var error by remember(row.cardId) { mutableStateOf<String?>(null) }
    LaunchedEffect(row.cardId, services.revision) {
        try {
            shown = services.core.show(row.cardId, back = true)
        } catch (e: Exception) {
            error = e.userMessage()
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        error?.let { T(it, Type.small, c.againInk) }
        val s = shown ?: return@Column
        T("${s.deckTitle} · ${row.reps} reviews · ${row.lapses} lapses", Type.meta, c.ink3)
        Spacer(Modifier.height(8.dp))
        val hooks = remember(s) { CardViewHooks(media = StoreMediaRenderer(services.core, s.media), math = services.math, comparer = services.previewHooks.comparer) }
        CardSurface(Modifier.fillMaxWidth()) { CardView(s.card, Modifier.fillMaxWidth(), hooks = hooks) }
    }
}
