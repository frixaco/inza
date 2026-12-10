package dev.inza.app

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpRect
import androidx.compose.ui.unit.height
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.core.DueCounts
import dev.inza.app.core.Grade
import dev.inza.app.ui.components.Badge
import dev.inza.app.ui.components.BadgeKind
import dev.inza.app.ui.components.CountsHead
import dev.inza.app.ui.components.CountsRow
import dev.inza.app.ui.components.GradeBar
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The largest system font (200 %) on a phone: no word breaks in two, no text is cut off. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w411dp-h891dp-xhdpi")
class FontScaleTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun countsBadgesAndGradesKeepTheirTextWhole() {
        val counts = DueCounts(new = 999, learning = 20, review = 12_345)
        compose.setContent {
            InzaTheme(false) {
                CompositionLocalProvider(LocalDensity provides Density(LocalDensity.current.density, fontScale = 2f)) {
                    Column {
                        Box(Modifier.testTag("head")) { CountsHead() }
                        Box(Modifier.testTag("counts")) { CountsRow(counts) }
                        // Squeezed by its row (a long deck title beside it): still one line, never a count in two.
                        Box(Modifier.width(120.dp).testTag("counts-squeezed")) { CountsRow(DueCounts(new = 4_321, learning = 7, review = 98_765)) }
                        // One line of each text style.
                        Box(Modifier.testTag("legend-line")) { T("New", Type.legend) }
                        Box(Modifier.testTag("count-line")) { T("1", TextStyle(fontFamily = InzaFonts.ui, fontSize = 15.sp, lineHeight = 24.sp)) }
                        Badge("learning", BadgeKind.Learn, Modifier.testTag("badge"))
                        GradeBar(Grade.entries.associateWith { "10mo" }, onGrade = {})
                    }
                }
            }
        }
        assertEquals("one line of legends", height("legend-line"), height("head"), 0.5f)
        assertEquals("one line of counts", height("count-line"), height("counts"), 0.5f)
        assertEquals("one line of squeezed counts", height("count-line"), height("counts-squeezed"), 0.5f)
        assertInside(text("12,345"), compose.onNodeWithTag("counts").getBoundsInRoot())
        assertInside(text("learning"), compose.onNodeWithTag("badge").getBoundsInRoot())
        val good = compose.onNodeWithContentDescription("Good, 10mo").getBoundsInRoot()
        assertInside(text("Good"), good)
        assertInside(compose.onAllNodesWithText("10mo", useUnmergedTree = true)[Grade.Good.ordinal].getUnclippedBoundsInRoot(), good)
        // Not cut off inside its own box either: each text's one line fits the width it got.
        for (t in listOf("12,345", "learning", "Good", "New")) {
            val layout = mutableListOf<TextLayoutResult>()
            compose.onAllNodesWithText(t, useUnmergedTree = true)[0].performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layout) }
            val l = layout.single()
            assertTrue("$t is cut off: ${l.multiParagraph.maxIntrinsicWidth} px in ${l.size.width}", l.multiParagraph.maxIntrinsicWidth <= l.size.width + 0.5f && !l.didOverflowHeight)
        }
    }

    private fun height(tag: String) = compose.onNodeWithTag(tag).getBoundsInRoot().height.value

    private fun text(text: String) = compose.onNodeWithText(text, useUnmergedTree = true).getUnclippedBoundsInRoot()

    private fun assertInside(inner: DpRect, outer: DpRect) {
        assertTrue("$inner inside $outer", inner.top >= outer.top && inner.bottom <= outer.bottom)
    }
}
