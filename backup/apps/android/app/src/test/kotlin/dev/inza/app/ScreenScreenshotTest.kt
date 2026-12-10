package dev.inza.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import dev.inza.app.core.CardRow
import dev.inza.app.core.Conflict
import dev.inza.app.core.ConflictField
import dev.inza.app.core.ConflictKind
import dev.inza.app.core.DeckSummary
import dev.inza.app.core.DeckView
import dev.inza.app.core.DueCounts
import dev.inza.app.core.FieldConflict
import dev.inza.app.core.ForecastDay
import dev.inza.app.core.Grade
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.ImportPreview
import dev.inza.app.core.MissingNote
import dev.inza.app.core.NoteUpdate
import dev.inza.app.core.Phase
import dev.inza.app.core.Pick
import dev.inza.app.core.QueueKind
import dev.inza.app.core.LostChange
import dev.inza.app.core.LostField
import dev.inza.app.core.Rejection
import dev.inza.app.core.ShownCard
import dev.inza.app.core.DayReviews
import dev.inza.app.core.Stats
import dev.inza.app.core.SyncIssues
import dev.inza.app.core.TargetMode
import dev.inza.app.core.TargetPreview
import dev.inza.app.core.TrueRetention
import dev.inza.app.ui.BrowseList
import dev.inza.app.ui.HomeActions
import dev.inza.app.ui.HomeContent
import dev.inza.app.ui.HomeState
import dev.inza.app.ui.ImportPreviewContent
import dev.inza.app.ui.IssuesContent
import dev.inza.app.ui.StatsContent
import dev.inza.app.ui.StudyActions
import dev.inza.app.ui.StudyContent
import dev.inza.app.ui.StudyView
import dev.inza.app.ui.SyncLine
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.TwoPane
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.Side
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/** A shown card from a fixture side, as the core would return it. */
private fun shown(fixture: String, side: Side): ShownCard {
    val card = fixtures().first { it.name == fixture }.sides.first { it.side == side }.card
    return ShownCard("c1", "example/kaishi:$fixture", "example/kaishi", "Kaishi 1.5k", card, emptyMap(), autoplay = false)
}

private val decks = listOf(
    DeckSummary(DeckView("example/kaishi", "Kaishi 1.5k"), DueCounts(18, 6, 83)),
    DeckSummary(DeckView("med/antibiotics", "Pharmacology · Antibiotics"), DueCounts(0, 3, 12)),
    DeckSummary(DeckView("rust/borrow", "Rust borrowing"), DueCounts(0, 0, 0)),
)

private val homeState = HomeState(
    decks = decks,
    total = DueCounts(18, 9, 95),
    issues = 1,
    syncLine = SyncLine("Synced 4 min ago"),
    signedIn = true,
)

@Composable
private fun Home(selected: String? = null, state: HomeState = homeState) = HomeContent(state, HomeActions(), selected)

private val intervals = mapOf(Grade.Again to "1m", Grade.Hard to "6m", Grade.Good to "10m", Grade.Easy to "4d")

@Composable
private fun Study(
    view: StudyView,
    wide: Boolean,
    counts: DueCounts = DueCounts(18, 6, 83),
    notice: String? = null,
    pressed: Grade? = null,
) = StudyContent(
    title = "Kaishi 1.5k",
    view = view,
    counts = counts,
    answered = 37,
    undoLabel = "Answer",
    notice = notice,
    pressed = pressed,
    error = null,
    cardState = CardViewState(),
    hooks = testHooks,
    wide = wide,
    onBack = if (wide) null else ({}),
    actions = StudyActions(),
)

private fun card(side: Side) = StudyView.Card(
    shown("02-kaishi-watashi", side),
    QueueKind.New,
    revealed = side == Side.Back,
    intervals = if (side == Side.Back) intervals else emptyMap(),
)

private val preview = ImportPreview(
    packageId = "example/kaishi",
    title = "Kaishi 1.5k",
    target = TargetPreview("example/kaishi", TargetMode.Update, TargetMode.Update, listOf(DeckView("example/kaishi", "Kaishi 1.5k"))),
    added = listOf("kaishi-0251", "kaishi-0252"),
    updated = listOf(
        NoteUpdate(
            "kaishi-0002-私",
            packageFields = listOf("prompt"),
            conflicts = listOf(FieldConflict("answer", base = JsonPrimitive("I"), learner = JsonPrimitive("I (polite)"), `package` = JsonPrimitive("I (polite, general)"), chosen = Pick.Learner)),
        ),
    ),
    unchanged = List(240) { "n$it" },
    missing = listOf(MissingNote("kaishi-0100")),
)

private val rows = listOf(
    CardRow("c1", "example/kaishi", "example/kaishi:oxygen", noteType = "prompt_response", sortField = "Symbol for oxygen?", phase = Phase.Review, intervalDays = 12),
    CardRow("c2", "example/kaishi", "example/kaishi:kaishi-0002-私", noteType = "prompt_response", sortField = "私", tags = listOf("jlpt/n5", "pronoun"), phase = Phase.New),
    CardRow("c3", "example/kaishi", "example/kaishi:kaishi-0002-私", variant = "reverse", sortField = "I (polite, general)", phase = Phase.Learning),
    CardRow("c4", "example/kaishi", "example/kaishi:wa-topic", variant = "c1", sortField = "私は学生です。", phase = Phase.Review, suspended = true),
)

private val stats = Stats(
    due = DueCounts(18, 6, 83),
    totalCards = 1_501,
    newCards = 1_214,
    learningCards = 8,
    reviewCards = 276,
    suspendedCards = 3,
    reviewsToday = 64,
    timeTodayMs = 9 * 60_000 + 30_000,
    forecast = List(30) { ForecastDay(it, learning = if (it < 2) 6 - it * 3 else 0, review = 20 + (it * 7) % 23) },
    retention = TrueRetention(120, 14, 80, 6, 0.913f, 0.896f, 0.93f),
    // A year to a Saturday: rest days, a slow start, busier weeks, and a 38-day streak.
    reviewsPerDay = List(365) { i ->
        DayReviews(20_764 - 364 + i, if (i < 327 && (i * 7 + i / 9) % 5 == 0) 0 else if (i < 120) (i * 13) % 17 else 10 + (i * 37) % 90)
    },
    streakDays = 38,
    totalReviews = 9_812,
)

private val issues = SyncIssues(
    rejected = listOf(
        Rejection(
            3,
            "The note breaks a rule of the deck format: a cloze note needs at least one cloze.",
            LostChange("note", "example/kaishi:wa-topic", listOf(LostField(1, "text", JsonPrimitive("私はアンです。")), LostField(2, "extra", JsonPrimitive("は marks the topic.")))),
        ),
    ),
    conflicts = listOf(
        Conflict(
            "ab12", "note", "example/kaishi:oxygen", ConflictKind.Field,
            listOf(ConflictField(4, "answer", JsonPrimitive("O"), JsonPrimitive("O (oxygen)")), ConflictField(9, "tags", JsonArray(listOf(JsonPrimitive("chem"))), JsonArray(emptyList()))),
        ),
    ),
)

private fun capture(compose: ComposeContentTestRule, name: String, content: @Composable () -> Unit) {
    var dark by mutableStateOf(false)
    compose.setContent {
        InzaTheme(dark) {
            Box(Modifier.fillMaxSize().background(LocalInzaColors.current.bg).testTag("screen")) { content() }
        }
    }
    val out = File("build/outputs/roborazzi/screens").apply { mkdirs() }
    for (d in listOf(false, true)) {
        dark = d
        compose.waitForIdle()
        compose.onNodeWithTag("screen").captureRoboImage(File(out, "${name}__${if (d) "dark" else "light"}.png").path)
    }
}

/** The app's screens on a phone, with data shaped like the core's. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w411dp-h891dp-xhdpi")
class PhoneScreenScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Test fun home() = capture(compose, "phone_home") { Home() }

    @Test fun homeEmpty() = capture(compose, "phone_home_empty") { Home(state = HomeState(decks = emptyList())) }

    /** Press and hold on a deck row opens its options; a tap opens the deck. */
    @Test fun pressAndHoldOpensDeckOptions() {
        var opened: String? = null
        var menu: String? = null
        compose.setContent {
            InzaTheme(false) { HomeContent(homeState, HomeActions(openDeck = { opened = it.id }, deckMenu = { menu = it.id }), null) }
        }
        compose.onNodeWithText("Rust borrowing").performTouchInput { longClick() }
        compose.waitForIdle()
        assertEquals("rust/borrow", menu)
        assertEquals(null, opened)
        compose.onNodeWithText("Rust borrowing").performClick()
        compose.waitForIdle()
        assertEquals("rust/borrow", opened)
    }

    /** The largest system font with four- and five-digit counts (FontScaleTest checks that they stay whole). */
    @Test fun homeLargeFont() = capture(compose, "phone_home_font200") {
        val big = homeState.copy(decks = decks.map { it.copy(counts = DueCounts(it.counts.new, 1_204, 12_345)) })
        CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale = 2f)) { Home(state = big) }
    }

    @Test fun homeSyncWarning() = capture(compose, "phone_home_sync_warning") {
        Home(state = homeState.copy(issues = 0, syncLine = SyncLine("Sign in again to sync. Your changes are kept.", warn = true)))
    }

    @Test fun studyFront() = capture(compose, "phone_study_front") { Study(card(Side.Front), wide = false) }

    @Test fun studyBack() = capture(compose, "phone_study_back") { Study(card(Side.Back), wide = false) }

    /** A leech after the last answer, and the grade being saved, pressed. */
    @Test fun studyBackLeech() = capture(compose, "phone_study_back_leech") {
        Study(card(Side.Back), wide = false, notice = "That card is a leech: it was tagged leech. Rewriting it often helps.", pressed = Grade.Hard)
    }

    @Test fun studyWaiting() = capture(compose, "phone_study_waiting") {
        Study(StudyView.Waiting(System.currentTimeMillis() + 7 * 60_000), wide = false, counts = DueCounts(0, 0, 0))
    }

    @Test fun studyDone() = capture(compose, "phone_study_done") { Study(StudyView.Done, wide = false, counts = DueCounts(0, 0, 0)) }

    @Test fun importPreview() = capture(compose, "phone_import") { ImportPreviewContent(preview, ImportChoices(), {}, {}) }

    @Test fun browse() = capture(compose, "phone_browse") {
        BrowseList("", {}, 0, {}, listOf(4, 1, 1, 1, 1, 0), rows.size, rows::getOrNull, null, null, { _, _ -> })
    }

    @Test fun browseSelecting() = capture(compose, "phone_browse_select") {
        BrowseList("", {}, 0, {}, listOf(4, 1, 1, 1, 1, 0), rows.size, rows::getOrNull, null, null, { _, _ -> }, marked = setOf("c2", "c3"))
    }

    @Test fun stats() = capture(compose, "phone_stats") { StatsContent(stats, 30) {} }

    @Test fun issues() = capture(compose, "phone_issues") { IssuesContent(issues) { _, _, _ -> } }
}

/** The tablet layout: the deck list beside the study pane. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w1280dp-h800dp-land-mdpi")
class TabletScreenScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Test fun homeAndStudy() = capture(compose, "tablet_home_study") {
        TwoPane(420.dp, list = { Home(selected = "example/kaishi") }, detail = { Study(card(Side.Back), wide = true) })
    }

    @Test fun stats() = capture(compose, "tablet_stats") { StatsContent(stats, 30) {} }

    @Test fun homeNoDeck() = capture(compose, "tablet_home_empty_pane") {
        TwoPane(420.dp, list = { Home() }, detail = { EmptyState("Choose a deck", "Its cards show here, one at a time.") })
    }
}
