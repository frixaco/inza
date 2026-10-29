package dev.inza.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import com.github.takahirom.roborazzi.captureRoboImage
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

/** The painter's hooks on the JVM: placeholder math and media, the fake typed comparison. */
val testHooks = CardViewHooks(comparer = FakeTypedComparer)

/**
 * One PNG per fixture, card side, and theme, from the expected trees in
 * crates/render/fixtures/cards. Written to build/outputs/roborazzi/cards/.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
// Robolectric runs Android 35+ only on Java 21; this machine has JDK 17.
@Config(sdk = [34], qualifiers = "w411dp-h2400dp-xhdpi")
class CardScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    private fun fixtures(): List<Fixture> {
        val dir = File(System.getProperty("inza.fixtures") ?: error("inza.fixtures is not set"))
        return dir.listFiles { f -> f.name.endsWith(".expected.json") }!!.sortedBy { it.name }.map {
            parseFixture(it.name.removeSuffix(".expected.json"), it.readText())
        }
    }

    @Test
    fun everyFixtureSide() {
        val fixtures = fixtures()
        assertTrue("fixtures missing", fixtures.size >= 20)
        val out = File("build/outputs/roborazzi/cards").apply { mkdirs() }
        var current by mutableStateOf<Triple<Fixture, RenderedSide, Boolean>?>(null)
        compose.setContent {
            val (fixture, side, dark) = current ?: return@setContent
            InzaTheme(dark) {
                Box(
                    Modifier
                        .testTag("shot")
                        .fillMaxWidth()
                        .wrapContentHeight()
                        .background(LocalInzaColors.current.bg)
                        .padding(16.dp),
                ) {
                    FixtureCard(fixture.name, side, testHooks, Modifier.fillMaxWidth())
                }
            }
        }
        var count = 0
        for (fixture in fixtures) for (side in fixture.sides) for (dark in listOf(false, true)) {
            current = Triple(fixture, side, dark)
            compose.waitForIdle()
            val variant = side.variant.ifEmpty { "forward" }
            val theme = if (dark) "dark" else "light"
            val name = "${fixture.name}__${variant}__${side.side.name.lowercase()}__$theme.png"
            compose.onNodeWithTag("shot").captureRoboImage(File(out, name).path)
            count++
        }
        assertTrue(count >= fixtures.size * 4)
    }
}

/** The gallery screen on a tablet, both themes. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w1280dp-h800dp-land-mdpi")
class GalleryScreenshotTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun tabletGallery() {
        val dir = File(System.getProperty("inza.fixtures")!!)
        val fixtures = dir.listFiles { f -> f.name.endsWith(".expected.json") }!!.sortedBy { it.name }
            .map { parseFixture(it.name.removeSuffix(".expected.json"), it.readText()) }
        var dark by mutableStateOf(false)
        compose.setContent { FixtureGallery(fixtures, dark, onToggleTheme = {}, hooks = testHooks) }
        val out = File("build/outputs/roborazzi/gallery").apply { mkdirs() }
        for (d in listOf(false, true)) {
            dark = d
            compose.waitForIdle()
            compose.onNodeWithTag("gallery").captureRoboImage(File(out, "tablet__${if (d) "dark" else "light"}.png").path)
        }
    }
}
