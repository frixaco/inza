package dev.inza.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import com.github.takahirom.roborazzi.captureRoboImage
import dev.inza.app.core.DeckView
import dev.inza.app.core.DueCounts
import dev.inza.app.core.ShownCard
import dev.inza.app.ui.DeckItem
import dev.inza.app.ui.HomeContent
import dev.inza.app.ui.HomeState
import dev.inza.app.ui.StudyContent
import dev.inza.app.ui.TwoPane
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.Side
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/** A shown card from a fixture side, as the core would return it. */
private fun shown(fixture: String, side: Side): ShownCard {
    val dir = File(System.getProperty("inza.fixtures")!!)
    val f = parseFixture(fixture, File(dir, "$fixture.expected.json").readText())
    val card = f.sides.first { it.side == side }.card
    return ShownCard("c1", "example/kaishi:$fixture", "example/kaishi", "Kaishi 1.5k", card, emptyMap(), autoplay = false)
}

private val homeState = HomeState(
    decks = listOf(
        DeckItem(DeckView("example/kaishi", "Kaishi 1.5k"), DueCounts(18, 6, 83)),
        DeckItem(DeckView("med/antibiotics", "Pharmacology · Antibiotics"), DueCounts(0, 3, 12)),
        DeckItem(DeckView("rust/borrow", "Rust borrowing"), DueCounts(0, 0, 0)),
    ),
    total = DueCounts(18, 9, 95),
)

@Composable
private fun Home(selected: String? = null) =
    HomeContent(homeState, selected, { _, _ -> }, {}, {}, {}, {}, {}, {})

@Composable
private fun Study(side: Side, wide: Boolean) {
    val card = shown("02-kaishi-watashi", side)
    StudyContent(
        title = "Kaishi 1.5k",
        counts = DueCounts(18, 6, 83),
        currentQueue = 0,
        shown = card,
        cardState = CardViewState(),
        hooks = testHooks,
        revealed = side == Side.Back,
        intervals = listOf("1m", "6m", "11m", "9d"),
        finished = false,
        canUndo = true,
        message = null,
        wide = wide,
        onBack = if (wide) null else ({}),
        onReveal = {},
        onGrade = {},
        onUndo = {},
        onReplay = {},
    )
}

private fun capture(compose: androidx.compose.ui.test.junit4.ComposeContentTestRule, dir: String, content: @Composable () -> Unit) {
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
        compose.onNodeWithTag("screen").captureRoboImage(File(out, "${dir}__${if (d) "dark" else "light"}.png").path)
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

    @Test fun studyFront() = capture(compose, "phone_study_front") { Study(Side.Front, wide = false) }

    @Test fun studyBack() = capture(compose, "phone_study_back") { Study(Side.Back, wide = false) }
}

/** The tablet layout: the deck list beside the study pane. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w1280dp-h800dp-land-mdpi")
class TabletScreenScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Test fun homeAndStudy() = capture(compose, "tablet_home_study") {
        TwoPane(left = { Home(selected = "example/kaishi") }, right = { Study(Side.Back, wide = true) })
    }
}
