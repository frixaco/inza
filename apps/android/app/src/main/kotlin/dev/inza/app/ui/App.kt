package dev.inza.app.ui

import android.content.Context
import android.graphics.Color
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.inza.app.Fixture
import dev.inza.app.FixtureGallery
import dev.inza.app.core.AppSettings
import dev.inza.app.core.AudioPlayer
import dev.inza.app.core.MediaInfo
import dev.inza.app.core.MediaSource
import dev.inza.app.core.StoreMediaRenderer
import dev.inza.app.core.Core
import dev.inza.app.core.CoreMathEngine
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.core.OkHttpTransport
import dev.inza.app.core.describe
import dev.inza.app.core.userMessage
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.GlyphMathPainter
import dev.inza.cardview.MathPainter
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors

/** What every screen uses: the account, settings, math, audio. */
class Services(val context: Context, val core: Core, val settings: AppSettings) {
    val math: MathPainter = GlyphMathPainter(CoreMathEngine)
    /** Media bytes: local, else fetched on demand while signed in. */
    val mediaSource = MediaSource(core) { if (settings.token != null) http() else null }
    val player = AudioPlayer(context, mediaSource)

    /** The image renderer for one shown card's media. */
    fun mediaRenderer(media: Map<String, MediaInfo>) = StoreMediaRenderer(mediaSource, media) { revision }

    /** Bumped after a change (import, sync, study), so lists load again. */
    var revision by mutableIntStateOf(0)

    /** A short message for the next screen (for example after an import). */
    var notice by mutableStateOf<String?>(null)

    fun changed() {
        revision++
    }

    /** The core's HTTP callback for the current server and token. */
    fun http(): OkHttpTransport = OkHttpTransport(settings.serverUrl, settings.token)

    /**
     * Syncs the account, then media (SYNC §10): uploads always; downloads of
     * cards due soon only on an unmetered network. Returns a status line.
     */
    suspend fun syncNow(): String {
        val http = http()
        val result = core.sync(http)
        settings.lastSyncMs = System.currentTimeMillis()
        val media = runCatching { core.syncMedia(http, if (unmetered()) "due_soon" else "none") }
        changed()
        val status = result.describe()
        return media.fold(
            onSuccess = { r ->
                val parts = listOfNotNull(
                    r.uploaded.takeIf { it > 0 }?.let { "$it media uploaded" },
                    r.downloaded.takeIf { it > 0 }?.let { "$it downloaded" },
                    (r.uploadFailed.size + r.downloadFailed.size).takeIf { it > 0 }?.let { "$it media failed" },
                )
                if (parts.isEmpty()) status else "$status ${parts.joinToString(", ")}."
            },
            onFailure = { "$status Media sync failed: ${it.userMessage()}" },
        )
    }

    private fun unmetered(): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }

    /** Painter hooks for card previews outside study (browse, gallery). */
    val previewHooks = CardViewHooks(math = math, comparer = CoreTypedComparer)
}

sealed interface ImportSource {
    data class Document(val uri: Uri) : ImportSource
    data object Sample : ImportSource
}

sealed interface Route {
    data object Home : Route
    data class Study(val deckId: String, val title: String) : Route
    data class Import(val source: ImportSource) : Route
    data class Browse(val deckId: String?) : Route
    data object Conflicts : Route
    data object Settings : Route
    data object Gallery : Route
}

class Nav {
    val stack = mutableStateListOf<Route>(Route.Home)
    val top: Route get() = stack.last()
    fun push(r: Route) {
        stack += r
    }
    fun pop() {
        if (stack.size > 1) stack.removeAt(stack.lastIndex)
    }
    fun home() {
        stack.clear()
        stack += Route.Home
    }
}

/** Width at which the app uses two panes (tablets, unfolded foldables). */
val WideWidth = 840.dp

@Composable
fun InzaApp(services: Services, dark: Boolean, fixtures: () -> List<Fixture>, pickZip: (onPicked: (Uri) -> Unit) -> Unit) {
    val nav = remember { Nav() }
    var themeDark by remember { mutableStateOf(themeChoice(services.settings.theme)) }
    val effectiveDark = themeDark ?: dark
    val activity = services.context as? ComponentActivity
    LaunchedEffect(effectiveDark) {
        // Status and navigation bar icons follow the app's theme, not only the system's.
        val style = if (effectiveDark) SystemBarStyle.dark(Color.TRANSPARENT) else SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
        activity?.enableEdgeToEdge(statusBarStyle = style, navigationBarStyle = style)
    }
    InzaTheme(effectiveDark) {
        val colors = LocalInzaColors.current
        BackHandler(enabled = nav.stack.size > 1) { nav.pop() }
        BoxWithConstraints(Modifier.fillMaxSize().background(colors.bg).windowInsetsPadding(WindowInsets.safeDrawing)) {
            val wide = maxWidth >= WideWidth
            val openImport = { pickZip { uri -> nav.push(Route.Import(ImportSource.Document(uri))) } }
            when (val route = nav.top) {
                Route.Home -> if (wide) {
                    var selected by remember { mutableStateOf<Pair<String, String>?>(null) }
                    TwoPane(
                        left = { HomeScreen(services, nav, openImport, selectedDeck = selected?.first) { id, title -> selected = id to title } },
                        right = {
                            val s = selected
                            if (s == null) EmptyPane("Choose a deck to study.") else StudyScreen(services, s.first, s.second, onBack = null, wide = true)
                        },
                    )
                } else {
                    HomeScreen(services, nav, openImport, selectedDeck = null) { id, title -> nav.push(Route.Study(id, title)) }
                }
                is Route.Study -> StudyScreen(services, route.deckId, route.title, onBack = nav::pop, wide = wide)
                is Route.Import -> ImportScreen(services, route.source, onDone = { nav.home() }, onBack = nav::pop)
                is Route.Browse -> BrowseScreen(services, route.deckId, wide, onBack = nav::pop)
                Route.Conflicts -> ConflictsScreen(services, onBack = nav::pop)
                Route.Settings -> SettingsScreen(
                    services,
                    onBack = nav::pop,
                    onGallery = { nav.push(Route.Gallery) },
                    onTheme = { themeDark = themeChoice(it) },
                )
                Route.Gallery -> {
                    var galleryDark by remember(effectiveDark) { mutableStateOf(effectiveDark) }
                    val list = remember { fixtures() }
                    FixtureGallery(list, galleryDark, onToggleTheme = { galleryDark = !galleryDark }, hooks = services.previewHooks)
                }
            }
        }
    }
}

/** The tablet layout: a list pane beside a detail pane, divided by a hairline. */
@Composable
fun TwoPane(left: @Composable () -> Unit, right: @Composable () -> Unit) {
    Row(Modifier.fillMaxSize()) {
        Box(Modifier.width(400.dp).fillMaxHeight()) { left() }
        Box(Modifier.width(1.dp).fillMaxHeight().background(LocalInzaColors.current.line))
        Box(Modifier.weight(1f).fillMaxHeight()) { right() }
    }
}

/** The theme setting: `light`, `dark`, or null to follow the system. */
fun themeChoice(setting: String): Boolean? = when (setting) {
    "light" -> false
    "dark" -> true
    else -> null
}

@Composable
private fun EmptyPane(text: String) {
    Box(Modifier.fillMaxSize(), contentAlignment = androidx.compose.ui.Alignment.Center) {
        T(text, Type.body, LocalInzaColors.current.ink3)
    }
}
