package dev.inza.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import dev.inza.app.core.DeckView
import dev.inza.app.core.DueCounts
import dev.inza.app.core.UrlConnectionTransport
import dev.inza.app.core.describe
import dev.inza.app.core.userMessage
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.launch

/** One deck with today's counts. */
data class DeckItem(val deck: DeckView, val counts: DueCounts)

/** What the home screen shows. */
data class HomeState(
    val decks: List<DeckItem>? = null,
    val total: DueCounts = DueCounts(),
    val conflicts: Int = 0,
    val syncStatus: String? = null,
    val syncing: Boolean = false,
    val signedIn: Boolean = false,
    val error: String? = null,
)

@Composable
fun HomeScreen(services: Services, nav: Nav, onImport: () -> Unit, selectedDeck: String?, onOpenDeck: (String, String) -> Unit) {
    val scope = rememberCoroutineScope()
    var state by remember { mutableStateOf(HomeState(signedIn = services.settings.token != null)) }
    LaunchedEffect(services.revision) {
        state = try {
            val core = services.core
            val decks = core.decks().map { DeckItem(it, core.counts(it.id)) }
            state.copy(decks = decks, total = core.counts(null), conflicts = core.conflicts().size, error = null)
        } catch (e: Exception) {
            state.copy(decks = state.decks ?: emptyList(), error = e.userMessage())
        }
    }
    HomeContent(
        state.copy(syncStatus = state.syncStatus ?: services.notice),
        selectedDeck = selectedDeck,
        onOpenDeck = onOpenDeck,
        onImport = onImport,
        onSample = { nav.push(Route.Import(ImportSource.Sample)) },
        onBrowse = { nav.push(Route.Browse(null)) },
        onConflicts = { nav.push(Route.Conflicts) },
        onSettings = { nav.push(Route.Settings) },
        onSync = {
            if (services.settings.token == null) {
                nav.push(Route.Settings)
            } else {
                scope.launch {
                    state = state.copy(syncing = true, syncStatus = "Syncing…")
                    val status = try {
                        val r = services.core.sync(UrlConnectionTransport(services.settings.serverUrl, services.settings.token))
                        services.settings.lastSyncMs = System.currentTimeMillis()
                        r.describe()
                    } catch (e: Exception) {
                        "Sync failed: ${e.userMessage()}"
                    }
                    state = state.copy(syncing = false, syncStatus = status)
                    services.changed()
                }
            }
        },
    )
}

@Composable
fun HomeContent(
    state: HomeState,
    selectedDeck: String?,
    onOpenDeck: (String, String) -> Unit,
    onImport: () -> Unit,
    onSample: () -> Unit,
    onBrowse: () -> Unit,
    onConflicts: () -> Unit,
    onSettings: () -> Unit,
    onSync: () -> Unit,
) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxSize().testTag("home")) {
        TopBar(null, null) {
            Btn(if (state.syncing) "Syncing…" else "Sync", onSync, kind = BtnKind.Ghost, size = BtnSize.Sm, enabled = !state.syncing)
            Btn("Settings", onSettings, kind = BtnKind.Ghost, size = BtnSize.Sm)
        }
        LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            item {
                Centered {
                    Spacer(Modifier.height(8.dp))
                    T("Today", Type.title, c.ink)
                    val total = state.total.total
                    T(
                        if (state.decks?.isEmpty() == true) "No decks yet." else if (total == 0) "Nothing due." else "%,d cards to study.".format(total),
                        Type.body,
                        c.ink2,
                    )
                    state.syncStatus?.let { Spacer(Modifier.height(4.dp)); T(it, Type.small, c.ink3) }
                    state.error?.let { Spacer(Modifier.height(4.dp)); T(it, Type.small, c.againInk) }
                    Spacer(Modifier.height(16.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        if (state.decks?.isEmpty() == true) {
                            Btn("Try a sample deck", onSample, kind = BtnKind.Solid)
                            Btn("Import", onImport)
                        } else {
                            Btn("Import", onImport)
                            Btn("Browse", onBrowse, kind = BtnKind.Ghost)
                        }
                        if (state.conflicts > 0) {
                            Btn("${state.conflicts} conflict${if (state.conflicts == 1) "" else "s"}", onConflicts, kind = BtnKind.Ghost)
                        }
                    }
                    Spacer(Modifier.height(16.dp))
                    if (!state.decks.isNullOrEmpty()) {
                        Row(Modifier.fillMaxWidth().padding(end = 17.dp), horizontalArrangement = Arrangement.End) { CountsHead() }
                    }
                }
            }
            items(state.decks.orEmpty(), key = { it.deck.id }) { item ->
                Centered {
                    DeckRow(
                        title = item.deck.title,
                        sub = when (val n = item.counts.total) {
                            0 -> "Nothing due"
                            1 -> "1 card due"
                            else -> "%,d cards due".format(n)
                        },
                        counts = item.counts,
                        selected = item.deck.id == selectedDeck,
                        onClick = { onOpenDeck(item.deck.id, item.deck.title) },
                    )
                }
            }
            if (state.decks?.isNotEmpty() == true) {
                item {
                    Centered {
                        Spacer(Modifier.height(8.dp))
                        Btn("Add the sample deck", onSample, kind = BtnKind.Ghost, size = BtnSize.Sm)
                        Spacer(Modifier.height(24.dp))
                    }
                }
            }
        }
    }
}
