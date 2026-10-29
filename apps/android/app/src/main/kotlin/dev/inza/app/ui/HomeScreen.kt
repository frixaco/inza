package dev.inza.app.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import dev.inza.app.core.DeckSummary
import dev.inza.app.core.DeckView
import dev.inza.app.core.DueCounts
import dev.inza.app.core.UserError
import dev.inza.app.core.userMessage
import dev.inza.app.sync.SyncOutcome
import dev.inza.app.sync.SyncStatus
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.BadgeKind
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.CountsHead
import dev.inza.app.ui.components.DangerBtn
import dev.inza.app.ui.components.DeckRow
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.Led
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.TopBar
import dev.inza.app.ui.components.TwoPane
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** What the deck list shows. */
data class HomeState(
    val decks: List<DeckSummary>? = null,
    val total: DueCounts = DueCounts(),
    val issues: Int = 0,
    val syncLine: SyncLine? = null,
    val signedIn: Boolean = false,
    val error: UserError? = null,
)

/** One line about sync under the day's total; [warn] lines need the learner. */
data class SyncLine(val text: String, val warn: Boolean = false)

/** The sync status in a few words, or null when there is nothing to say. */
fun syncLine(status: SyncStatus, signedIn: Boolean, nowMs: Long): SyncLine? {
    if (!signedIn) return null
    if (status.running) return SyncLine("Syncing…")
    val last = status.lastSyncedMs?.let { "Synced ${agoLabel(it, nowMs)}" }
    return when (val o = status.outcome) {
        null -> last?.let(::SyncLine)
        is SyncOutcome.Synced -> SyncLine(listOfNotNull(last, o.waiting.takeIf { it > 0 }?.let { count(it, "change") + " waiting" }).joinToString(" · "))
        is SyncOutcome.UpdateRequired -> if (o.serverTooNew) {
            SyncLine("Update Inza to sync: the server has changes this version cannot read. Your changes are kept.", warn = true)
        } else {
            SyncLine("Update Inza to sync: the server no longer accepts this version. Your changes are kept.", warn = true)
        }
        SyncOutcome.SignInExpired -> SyncLine("Sign in again to sync. Your changes are kept.", warn = true)
        is SyncOutcome.WillRetry -> SyncLine("${o.message} Trying again ${inLabel(o.atMs, nowMs)}.")
        is SyncOutcome.Failed -> SyncLine("Sync failed: ${o.message}", warn = true)
    }
}

@Composable
fun HomeScreen(ctx: ScreenContext) {
    val graph = ctx.graph
    val loaded by graph.core.observe {
        val (decks, total) = summaries()
        val issues = issues().let { it.conflicts.size + it.rejected.size }
        Triple(decks, total, issues)
    }
    val session by graph.account.session.collectAsState()
    val sync by graph.sync.status.collectAsState()
    // The deck open in the study pane; saved, so a recreated activity keeps it.
    var selected by rememberSaveable(stateSaver = OpenDeck) { mutableStateOf<DeckView?>(null) }
    var menu by remember { mutableStateOf<DeckView?>(null) }
    val data = loaded.value
    val state = HomeState(
        decks = data?.first,
        total = data?.second ?: DueCounts(),
        issues = data?.third ?: 0,
        syncLine = syncLine(sync, session != null, System.currentTimeMillis()),
        signedIn = session != null,
        error = loaded.error,
    )
    // A deck that went away (deleted here or on another device) leaves the study pane.
    val shownDeck = selected?.takeIf { s -> data?.first?.any { it.deck.id == s.id } != false }
    val actions = HomeActions(
        openDeck = { deck -> if (ctx.wide) selected = deck else ctx.nav.push(Route.Study(deck.id, deck.title)) },
        deckMenu = { menu = it },
        import = { ctx.host.pickPackage { ctx.nav.push(Route.Import(ImportSource.Document(it))) } },
        sample = { ctx.nav.push(Route.Import(ImportSource.Sample)) },
        browse = { ctx.nav.push(Route.Browse(null)) },
        stats = { ctx.nav.push(Route.Stats(null)) },
        issues = { ctx.nav.push(Route.Issues) },
        settings = { ctx.nav.push(Route.Settings) },
        sync = graph.sync::syncNow,
    )
    if (ctx.wide) {
        TwoPane(
            listWidth = 420.dp,
            list = { HomeContent(state, actions, selected = shownDeck?.id) },
            detail = {
                val deck = shownDeck
                if (deck == null) {
                    EmptyState("Choose a deck", "Its cards show here, one at a time.")
                } else {
                    StudyScreen(ctx, deck.id, deck.title, onBack = null)
                }
            },
        )
    } else if (shownDeck != null) {
        // The window narrowed (split screen, portrait) while a deck was open: it stays open.
        BackHandler { selected = null }
        StudyScreen(ctx, shownDeck.id, shownDeck.title, onBack = { selected = null })
    } else {
        HomeContent(state, actions, selected = null)
    }
    menu?.let { deck -> DeckMenu(ctx, deck) { menu = null } }
}

private val OpenDeck = Saver<DeckView?, List<String>>(
    save = { deck -> deck?.let { listOf(it.id, it.title) } },
    restore = { DeckView(it[0], it[1]) },
)

class HomeActions(
    val openDeck: (DeckView) -> Unit = {},
    val deckMenu: (DeckView) -> Unit = {},
    val import: () -> Unit = {},
    val sample: () -> Unit = {},
    val browse: () -> Unit = {},
    val stats: () -> Unit = {},
    val issues: () -> Unit = {},
    val settings: () -> Unit = {},
    val sync: () -> Unit = {},
)

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun HomeContent(state: HomeState, actions: HomeActions, selected: String?) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxSize().testTag("home")) {
        TopBar(null, null) {
            if (state.signedIn) Btn("Sync", actions.sync, kind = BtnKind.Ghost, size = BtnSize.Sm)
            Btn("Settings", actions.settings, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
        val decks = state.decks
        if (decks != null && decks.isEmpty()) {
            EmptyState(
                "No decks yet",
                "Import an Open Deck package (a .zip), or start with the sample deck.",
                action = {
                    ButtonRow {
                        Btn("Try the sample deck", actions.sample, kind = BtnKind.Solid)
                        Btn("Import a deck", actions.import)
                    }
                },
            )
            return@Column
        }
        LazyColumn(Modifier.fillMaxSize()) {
            item {
                Centered {
                    Spacer(Modifier.height(8.dp))
                    T("Today", Type.title, c.ink)
                    val total = state.total.total
                    if (decks != null) T(if (total == 0) "Nothing due." else count(total, "card") + " to study.", Type.body, c.ink2)
                    state.syncLine?.let { line ->
                        Spacer(Modifier.height(4.dp))
                        T(line.text, Type.small, if (line.warn) c.hardInk else c.ink3)
                    }
                    if (state.issues > 0) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Led(c.hard)
                            T(count(state.issues, "sync issue") + " to settle", Type.small, c.hardInk)
                            Btn("Review", actions.issues, kind = BtnKind.Ghost, size = BtnSize.Sm)
                        }
                    }
                    state.error?.let {
                        Spacer(Modifier.height(4.dp))
                        ErrorText(it)
                    }
                    Spacer(Modifier.height(12.dp))
                    ButtonRow {
                        Btn("Import", actions.import)
                        Btn("Browse", actions.browse, kind = BtnKind.Ghost)
                        Btn("Stats", actions.stats, kind = BtnKind.Ghost)
                    }
                    Spacer(Modifier.height(16.dp))
                    if (!decks.isNullOrEmpty()) {
                        Row(Modifier.fillMaxWidth().padding(end = 17.dp), horizontalArrangement = Arrangement.End) { CountsHead() }
                        Spacer(Modifier.height(4.dp))
                    }
                }
            }
            items(decks.orEmpty(), key = { it.deck.id }) { item ->
                Centered(Modifier.padding(bottom = 8.dp)) {
                    val deck = item.deck
                    DeckRow(
                        title = deck.title,
                        sub = if (item.counts.total == 0) "Done for today" else "${number(item.counts.total)} to study",
                        counts = item.counts,
                        selected = deck.id == selected,
                        onClick = { actions.openDeck(deck) },
                        modifier = Modifier
                            .combinedClickable(onClick = { actions.openDeck(deck) }, onLongClick = { actions.deckMenu(deck) })
                            .semantics { customActions = listOf(CustomAccessibilityAction("Deck options") { actions.deckMenu(deck); true }) },
                    )
                }
            }
            item {
                Centered {
                    if (!decks.isNullOrEmpty()) T("Press and hold a deck for its options.", Type.meta, c.ink3, Modifier.padding(vertical = 8.dp))
                    Spacer(Modifier.height(72.dp))
                }
            }
        }
    }
}

/** A deck's actions: study, browse, options, stats, export, delete. */
@Composable
private fun DeckMenu(ctx: ScreenContext, deck: DeckView, onDismiss: () -> Unit) {
    val c = LocalInzaColors.current
    // Not the dialog's own scope: the dialog closes before the save dialog answers.
    val scope = ctx.graph.scope
    val context = LocalContext.current.applicationContext
    var personal by remember { mutableStateOf(false) }
    val go = { route: Route ->
        onDismiss()
        ctx.nav.push(route)
    }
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
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            T(deck.title, Type.heading, c.ink)
            T(deck.packageId ?: deck.id, Type.mono, c.ink3)
            Spacer(Modifier.height(4.dp))
            ButtonRow {
                Btn("Study", { go(Route.Study(deck.id, deck.title)) }, kind = BtnKind.Solid, size = BtnSize.Sm)
                Btn("Browse", { go(Route.Browse(deck.id)) }, size = BtnSize.Sm)
                Btn("Options", { go(Route.DeckOptions(deck.id)) }, size = BtnSize.Sm)
                Btn("Stats", { go(Route.Stats(deck.id)) }, size = BtnSize.Sm)
            }
            SettingRow("Export package", "A .zip with every ID kept.") {
                Btn("Export", {
                    onDismiss()
                    ctx.host.createDocument("${deck.title}.zip", "application/zip") { uri ->
                        scope.launch {
                            try {
                                val bytes = ctx.graph.core.exportZip(deck.id, personal)
                                withContext(Dispatchers.IO) {
                                    context.contentResolver.openOutputStream(uri)!!.use { it.write(bytes) }
                                }
                                ctx.notify("Exported ${deck.title}.")
                            } catch (e: Exception) {
                                ctx.notify("Export failed: ${e.userMessage()}")
                            }
                        }
                    }
                }, size = BtnSize.Sm)
            }
            SettingRow("Include personal notes", "Your own field on each note.") {
                Switch(personal, { personal = it }, "Include personal notes")
            }
            Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
                DangerBtn("Delete deck", "Delete “${deck.title}”?", {
                    onDismiss()
                    scope.launch {
                        try {
                            ctx.graph.core.deleteDeck(deck.id)
                            ctx.notify(Notice("Deleted ${deck.title}.", "Undo" to { scope.launch { runCatching { ctx.graph.core.undo() } } }))
                        } catch (e: Exception) {
                            ctx.notify("Could not delete the deck: ${e.userMessage()}")
                        }
                    }
                }, size = BtnSize.Sm)
            }
            Badge("Reviewed cards stay archived with their history.", BadgeKind.Neutral)
        }
    }
}
