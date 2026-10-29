package dev.inza.cardview

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.LocalInzaColors

/** The size of laid-out math, in px. [baselinePx] is measured from the top. */
class MathMetrics(
    val widthPx: Float,
    val heightPx: Float,
    val baselinePx: Float,
    /** Whatever the engine needs to draw what it measured, such as positioned glyphs. */
    val layout: Any? = null,
)

/**
 * The hook for Inza's MathML layout engine (a separate Rust crate): it
 * measures sanitized MathML at the surrounding text size and draws the
 * positioned glyphs it produced.
 *
 * Inline math sits in a text placeholder centered on the text
 * (`TextCenter`). A painter that aligns on the baseline makes the box tall
 * enough that [MathMetrics.baselinePx] falls on the text baseline
 * ([GlyphMathPainter]).
 */
interface MathPainter {
    fun measure(mathml: String, display: Boolean, style: TextStyle, density: Density, measurer: TextMeasurer): MathMetrics

    @Composable
    fun Draw(mathml: String, display: Boolean, metrics: MathMetrics, style: TextStyle, color: Color?)
}

internal fun MathPainter.measure(mathml: String, display: Boolean, style: TextStyle, env: PaintEnv): MathMetrics =
    measure(mathml, display, style, env.density, env.measurer)

/** Until the math engine is wired in: a dashed box that shows the MathML source. */
object PlaceholderMathPainter : MathPainter {
    private const val INLINE_CHARS = 28

    private fun inlineText(mathml: String) =
        if (mathml.length > INLINE_CHARS) mathml.take(INLINE_CHARS) + "…" else mathml

    private fun inlineStyle(style: TextStyle) = style.copy(
        fontFamily = InzaFonts.mono,
        fontWeight = FontWeight.Normal,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        textAlign = TextAlign.Start,
    )

    override fun measure(mathml: String, display: Boolean, style: TextStyle, density: Density, measurer: TextMeasurer): MathMetrics {
        val text = measurer.measure(inlineText(mathml), inlineStyle(style), softWrap = false, maxLines = 1)
        val pad = with(density) { 6.dp.toPx() }
        val height = with(density) { maxOf(text.size.height.toFloat() + pad, style.fontSize.toPx() * 1.2f) }
        return MathMetrics(text.size.width + 2 * pad, height, height * 0.75f)
    }

    @Composable
    override fun Draw(mathml: String, display: Boolean, metrics: MathMetrics, style: TextStyle, color: Color?) {
        val colors = LocalInzaColors.current
        val border = colors.ink3
        val dashed = Modifier.drawBehind {
            val stroke = 1.dp.toPx()
            drawRoundRect(
                color = border,
                topLeft = androidx.compose.ui.geometry.Offset(stroke / 2, stroke / 2),
                size = androidx.compose.ui.geometry.Size(size.width - stroke, size.height - stroke),
                cornerRadius = CornerRadius(4.dp.toPx()),
                style = Stroke(stroke, pathEffect = PathEffect.dashPathEffect(floatArrayOf(4 * stroke, 3 * stroke))),
            )
        }
        val ink = color ?: colors.ink2
        if (!display) {
            Box(
                Modifier.fillMaxSize().then(dashed).padding(horizontal = 6.dp).semantics { contentDescription = "Math" },
                contentAlignment = androidx.compose.ui.Alignment.CenterStart,
            ) {
                BasicText(inlineText(mathml), style = inlineStyle(style).copy(color = ink), softWrap = false, maxLines = 1)
            }
            return
        }
        Column(
            dashed.fillMaxWidth().padding(12.dp).semantics { contentDescription = "Math" },
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            BasicText(
                "MathML · display",
                style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 18.sp, color = colors.ink3),
            )
            BasicText(
                mathml,
                style = inlineStyle(style).copy(color = ink, lineHeight = 15.sp),
                maxLines = 8,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
