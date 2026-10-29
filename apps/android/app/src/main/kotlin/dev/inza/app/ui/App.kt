package dev.inza.app.ui

import android.content.res.Configuration
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.compose.ui.unit.dp
import dev.inza.app.AppGraph
import dev.inza.app.BuildConfig
import dev.inza.app.Fixture
import dev.inza.app.FixtureGallery
import dev.inza.app.account.ThemeChoice
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.LocalHardwareKeyboard
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.LocalNoticeSpace
import dev.inza.app.ui.components.NoticeBar
import dev.inza.app.ui.components.NoticeSpace
import dev.inza.app.ui.components.noticeArea
import dev.inza.app.ui.components.TwoPaneWidth
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import dev.inza.app.core.AppJson
import kotlinx.coroutines.delay
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** What the screens ask of the activity: the system's file pickers and the browser. */
interface Host {
    /** Lets the learner pick a deck package, then opens its import. */
    fun pickPackage()

    /** Lets the learner choose where to save deck [deckId] as a package, then writes it there. */
    fun exportPackage(deckId: String, title: String, personal: Boolean)

    fun openBrowser(url: Uri)

    /** Status and navigation bar icons follow the app's theme, not only the system's. */
    fun setDarkBars(dark: Boolean)
}

/** Where a package to import comes from. */
sealed interface ImportSource {
    data class Document(val uri: Uri) : ImportSource
    data object Sample : ImportSource
}

sealed interface Route {
    data object Home : Route
    data class Study(val deckId: String, val title: String) : Route
    data class Import(val source: ImportSource) : Route
    data class Browse(val deckId: String?) : Route
    data class EditNote(val key: String) : Route
    data class DeckOptions(val deckId: String) : Route
    data class Stats(val deckId: String?) : Route
    data object Issues : Route
    data object Settings : Route
    data object Gallery : Route
}

/**
 * A back stack of routes. Only the top route is composed, so state that must
 * outlive a visit to another screen (the card being studied while its note
 * is edited) is [retain]ed here, for as long as its route stays on the stack.
 *
 * The app graph holds it, so a recreated activity (a font size or locale
 * change, a low-memory restart of the activity) keeps the screens and their
 * retained state; the routes also go into the activity's saved state for a
 * process that the system killed in the background.
 */
class Nav {
    val stack = mutableStateListOf<Route>(Route.Home)
    val top: Route get() = stack.last()

    private val retained = HashMap<Pair<Int, Any>, Any>()

    fun push(route: Route) {
        stack += route
    }

    fun pop() {
        if (stack.size > 1) stack.removeAt(stack.lastIndex)
        forgetAbove(stack.size)
    }

    /** Back to the deck list, then [then] on top of it. */
    fun reset(then: Route? = null) {
        stack.clear()
        stack += Route.Home
        forgetAbove(1)
        if (then != null) stack += then
    }

    /** The value under [key] for the current top route, made by [create] on first use. */
    @Suppress("UNCHECKED_CAST")
    fun <T : Any> retain(key: Any, create: () -> T): T =
        retained.getOrPut(stack.lastIndex to key, create) as T

    private fun forgetAbove(size: Int) {
        retained.keys.removeAll { it.first >= size }
    }

    /** The routes, for the activity's saved state; an import of a picked file is left out (its file grant ends with the process). */
    fun save(): ArrayList<String> = stack.mapNotNullTo(ArrayList()) { route ->
        when (route) {
            Route.Home -> listOf("home")
            is Route.Study -> listOf("study", route.deckId, route.title)
            is Route.Import -> if (route.source == ImportSource.Sample) listOf("import-sample") else null
            is Route.Browse -> listOfNotNull("browse", route.deckId)
            is Route.EditNote -> listOf("edit", route.key)
            is Route.DeckOptions -> listOf("options", route.deckId)
            is Route.Stats -> listOfNotNull("stats", route.deckId)
            Route.Issues -> listOf("issues")
            Route.Settings -> listOf("settings")
            Route.Gallery -> listOf("gallery")
        }?.let { AppJson.encodeToString(ListSerializer(String.serializer()), it) }
    }

    /** Puts back the routes of [save] (after the process was killed in the background). */
    fun restore(saved: List<String>) {
        val routes = saved.mapNotNull { runCatching { AppJson.decodeFromString(ListSerializer(String.serializer()), it) }.getOrNull() }.mapNotNull { r ->
            when (r.first()) {
                "home" -> Route.Home
                "study" -> Route.Study(r[1], r[2])
                "import-sample" -> Route.Import(ImportSource.Sample)
                "browse" -> Route.Browse(r.getOrNull(1))
                "edit" -> Route.EditNote(r[1])
                "options" -> Route.DeckOptions(r[1])
                "stats" -> Route.Stats(r.getOrNull(1))
                "issues" -> Route.Issues
                "settings" -> Route.Settings
                "gallery" -> Route.Gallery
                else -> null
            }
        }
        if (routes.firstOrNull() != Route.Home) return
        stack.clear()
        stack.addAll(routes)
        forgetAbove(0)
    }
}

/** A short message shown at the bottom of the screen, with an optional action. */
data class Notice(val text: String, val action: Pair<String, () -> Unit>? = null, val id: Long = System.nanoTime())

/** The app: the theme, the route on top of the stack, and the notice bar. */
@Composable
fun InzaApp(
    graph: AppGraph,
    host: Host,
    fixtures: () -> List<Fixture>,
    nav: Nav = remember { Nav() },
    notices: StateFlow<Notice?> = remember { MutableStateFlow(null) },
) {
    val choice by graph.account.theme.collectAsState()
    val dark = when (choice) {
        ThemeChoice.System -> isSystemInDarkTheme()
        ThemeChoice.Light -> false
        ThemeChoice.Dark -> true
    }
    LaunchedEffect(dark) { host.setDarkBars(dark) }
    var notice by remember { mutableStateOf<Notice?>(null) }
    val outside by notices.collectAsState()
    LaunchedEffect(outside) { outside?.let { notice = it } }
    LaunchedEffect(notice?.id) {
        if (notice != null) {
            delay(5_000)
            notice = null
        }
    }
    val config = LocalConfiguration.current
    val keyboard = config.keyboard == Configuration.KEYBOARD_QWERTY && config.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_NO
    InzaTheme(dark) {
        val noticeSpace = remember { NoticeSpace() }
        CompositionLocalProvider(LocalHardwareKeyboard provides keyboard, LocalNoticeSpace provides noticeSpace) {
            BackHandler(enabled = nav.stack.size > 1) { nav.pop() }
            BoxWithConstraints(
                Modifier
                    // UiAutomator (the macrobenchmarks) finds nodes by their test tags.
                    .semantics { testTagsAsResourceId = true }
                    .fillMaxSize()
                    .background(LocalInzaColors.current.bg)
                    .windowInsetsPadding(WindowInsets.safeDrawing)
                    .noticeArea(noticeSpace),
            ) {
                val wide = maxWidth >= TwoPaneWidth
                val ctx = ScreenContext(graph, nav, host, wide) { notice = it }
                Route(ctx, nav.top, dark, fixtures)
                notice?.let { n ->
                    NoticeBar(
                        n.text,
                        n.action?.let { (label, run) -> label to { notice = null; run() } },
                        // Above the screen's bottom action, if it shows one (NoticeSpace).
                        Modifier.align(Alignment.BottomCenter).padding(start = 16.dp, end = 16.dp, bottom = noticeSpace.bottom()),
                    )
                }
            }
        }
    }
}

/** What each screen gets: the graph, navigation, the activity, the layout width, and the notice bar. */
class ScreenContext(
    val graph: AppGraph,
    val nav: Nav,
    val host: Host,
    val wide: Boolean,
    val notify: (Notice) -> Unit,
) {
    fun notify(text: String) = notify(Notice(text))
}

@Composable
private fun Route(ctx: ScreenContext, route: Route, dark: Boolean, fixtures: () -> List<Fixture>) {
    val nav = ctx.nav
    when (route) {
        Route.Home -> HomeScreen(ctx)
        is Route.Study -> StudyScreen(ctx, route.deckId, route.title, onBack = nav::pop)
        is Route.Import -> ImportScreen(ctx, route.source)
        is Route.Browse -> BrowseScreen(ctx, route.deckId)
        is Route.EditNote -> NoteEditorScreen(ctx, route.key)
        is Route.DeckOptions -> DeckOptionsScreen(ctx, route.deckId)
        is Route.Stats -> StatsScreen(ctx, route.deckId)
        Route.Issues -> IssuesScreen(ctx)
        Route.Settings -> SettingsScreen(ctx)
        Route.Gallery -> if (BuildConfig.DEBUG) {
            var galleryDark by remember(dark) { mutableStateOf(dark) }
            val list = remember { fixtures() }
            Screen("Card fixtures · ${list.size}", nav::pop, "fixtures", actions = {
                Btn(if (galleryDark) "Light" else "Dark", { galleryDark = !galleryDark }, kind = BtnKind.Ghost, size = BtnSize.Sm)
            }) {
                InzaTheme(galleryDark) { FixtureGallery(list, ctx.graph.previewHooks) }
            }
        }
    }
}
