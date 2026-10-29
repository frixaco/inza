package dev.inza.cardview

import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.Placeholder
import androidx.compose.ui.text.PlaceholderVerticalAlign
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.text.style.BaselineShift
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.isSpecified
import androidx.compose.ui.unit.sp
import dev.inza.cardview.model.Baseline
import dev.inza.cardview.model.ColorName
import dev.inza.cardview.model.Dir
import dev.inza.cardview.model.Inline
import dev.inza.cardview.model.Style
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.colorShades
import dev.inza.cardview.theme.defaultMarkBackground
import dev.inza.cardview.theme.highlightColor
import kotlin.math.max
import kotlin.math.roundToInt

/** A rounded box drawn behind a range of text: mark, background color, code, kbd, cloze hole. */
internal class Decoration(
    val start: Int,
    val end: Int,
    val fill: Color?,
    val border: Color?,
    val dashed: Boolean,
    /** The font size of the range, in px, to size the box around the glyphs. */
    val fontPx: Float,
)

/** Inline content built for one text layout. */
internal class RichText(
    val text: AnnotatedString,
    val inlineContent: Map<String, InlineTextContent>,
    val placeholders: List<AnnotatedString.Range<Placeholder>>,
    val decorations: List<Decoration>,
) {
    val hasPlaceholders: Boolean get() = placeholders.isNotEmpty()
}

private const val THIN_SPACE = "\u2009"

/** Builds an [AnnotatedString] with placeholders from card tree inlines. */
internal class InlineBuilder(private val env: PaintEnv, private val style: TextStyle) {
    private val out = AnnotatedString.Builder()
    private val inlineContent = mutableMapOf<String, InlineTextContent>()
    private val placeholders = mutableListOf<AnnotatedString.Range<Placeholder>>()
    private val decorations = mutableListOf<Decoration>()
    private val fontPx: Float = with(env.density) { style.fontSize.toPx() }

    fun add(inlines: List<Inline>): InlineBuilder {
        for (inline in inlines) {
            when (inline) {
                is Inline.Text -> text(inline.text, inline.style)
                Inline.LineBreak -> out.append('\n')
                is Inline.Ruby -> ruby(inline)
                is Inline.Math -> math(inline)
                is Inline.ClozeHole -> hole(inline)
                is Inline.Input -> input(inline)
            }
        }
        return this
    }

    fun build() = RichText(out.toAnnotatedString(), inlineContent, placeholders, decorations)

    /** Appends text in this builder's style. */
    fun plain(text: String, span: SpanStyle? = null, fill: Color? = null): InlineBuilder {
        val start = out.length
        if (span != null) out.withStyle(span) { append(text) } else out.append(text)
        if (fill != null) decorations += Decoration(start, out.length, fill, null, false, fontPx)
        return this
    }

    private fun text(text: String, s: Style) {
        val colors = env.colors
        val scale = scaleOf(s)
        val boxed = s.code || s.kbd
        val content = isolate(if (boxed) THIN_SPACE + text + THIN_SPACE else text, s.dir)
        val start = out.length
        val span = spanStyle(s, scale)
        val append: AnnotatedString.Builder.() -> Unit = { withStyle(span) { append(content) } }
        val link = s.link
        if (link != null) {
            out.withLink(
                LinkAnnotation.Url(
                    link,
                    TextLinkStyles(style = SpanStyle(textDecoration = TextDecoration.Underline)),
                ),
            ) { append() }
        } else {
            out.append()
        }
        val end = out.length
        val px = fontPx * scale
        if (s.mark || s.background != null) {
            val fill = s.background?.let { colorShades(it, colors.dark).background }
                ?: defaultMarkBackground(colors.dark)
            decorations += Decoration(start, end, fill, null, false, px)
        }
        if (s.code) decorations += Decoration(start, end, colors.sunk, null, false, px)
        if (s.kbd) decorations += Decoration(start, end, colors.surface, colors.lineStrong, false, px)
    }

    private fun spanStyle(s: Style, scale: Float): SpanStyle {
        val colors = env.colors
        val decorations = buildList {
            if (s.underline || s.inserted) add(TextDecoration.Underline)
            if (s.strike || s.deleted) add(TextDecoration.LineThrough)
        }
        val activeCloze = s.cloze?.active == true
        val color = when {
            s.color != null -> colorShades(s.color, colors.dark).text
            s.highlight != null -> highlightColor(s.highlight, colors.dark) ?: Color.Unspecified
            activeCloze -> colorShades(ColorName.Blue, colors.dark).text
            else -> Color.Unspecified
        }
        return SpanStyle(
            color = color,
            fontWeight = if (s.bold || activeCloze) FontWeight.Bold else null,
            fontStyle = if (s.italic || s.variable) FontStyle.Italic else null,
            fontFamily = if (s.code || s.kbd || s.samp) InzaFonts.mono else null,
            fontSize = if (scale != 1f) scale.em else TextUnit.Unspecified,
            baselineShift = when (s.baseline) {
                Baseline.Normal -> null
                Baseline.Sub -> BaselineShift(-0.2f)
                Baseline.Super -> BaselineShift(0.4f)
            },
            textDecoration = if (decorations.isEmpty()) null else TextDecoration.combine(decorations),
            localeList = s.lang?.let { LocaleList(it) },
        )
    }

    private fun scaleOf(s: Style): Float {
        var scale = 1f
        if (s.small) scale *= 0.83f
        if (s.baseline != Baseline.Normal) scale *= 0.75f
        if (s.code || s.kbd || s.samp) scale *= 0.88f
        return scale
    }

    private fun hole(hole: Inline.ClozeHole) {
        val colors = env.colors
        val start = out.length
        out.withStyle(SpanStyle(color = colors.ink3, fontWeight = FontWeight.Medium)) {
            append(THIN_SPACE + hole.text + THIN_SPACE)
        }
        decorations += Decoration(start, out.length, colors.sunk, colors.ink3, true, fontPx)
    }

    private fun ruby(ruby: Inline.Ruby) {
        val baseStyle = style.copy(lineHeight = TextUnit.Unspecified)
        val base = InlineBuilder(env, baseStyle).add(ruby.base).build()
        val annotationSize = max(fontPx * 0.32f, with(env.density) { 12.sp.toPx() })
        val annotationStyle = baseStyle.copy(
            fontSize = with(env.density) { annotationSize.toSp() },
            fontWeight = FontWeight.Medium,
            letterSpacing = 0.08.em,
            color = env.colors.ink2,
        )
        val annotation = InlineBuilder(env, annotationStyle).add(ruby.annotation).build()
        val baseLayout = env.measurer.measure(base.text, baseStyle, placeholders = base.placeholders, softWrap = false)
        val annotationLayout = env.measurer.measure(annotation.text, annotationStyle, softWrap = false)
        val width = max(baseLayout.size.width, annotationLayout.size.width)
        val height = baseLayout.size.height + annotationLayout.size.height
        placeholder(
            alternate = base.text.text,
            widthPx = width.toFloat(),
            heightPx = height.toFloat(),
            align = PlaceholderVerticalAlign.TextBottom,
        ) {
            RubyLayout(
                annotation = { RichTextView(annotation, annotationStyle) },
                base = { RichTextView(base, baseStyle) },
            )
        }
    }

    private fun math(math: Inline.Math) {
        val metrics = env.hooks.math.measure(math.mathml, display = false, style = style, env = env)
        val color = math.style.color?.let { colorShades(it, env.colors.dark).text }
        // Centered on the text; the painter sizes the box so the formula's baseline is the text baseline.
        placeholder(
            alternate = "math",
            widthPx = metrics.widthPx,
            heightPx = metrics.heightPx,
            align = PlaceholderVerticalAlign.TextCenter,
        ) {
            env.hooks.math.Draw(math.mathml, display = false, metrics = metrics, style = style, color = color)
        }
    }

    private fun input(input: Inline.Input) {
        val hint = input.placeholder
        val hintWidth = if (hint == null) 0 else env.measurer.measure(hint, style).size.width
        val width = max(fontPx * 3.5f, hintWidth + fontPx * 1.2f)
        placeholder(
            alternate = "input",
            widthPx = width,
            heightPx = fontPx * 1.4f,
            align = PlaceholderVerticalAlign.TextBottom,
        ) {
            InlineTypedField(slot = input.slot, placeholder = hint, style = style)
        }
    }

    private fun placeholder(
        alternate: String,
        widthPx: Float,
        heightPx: Float,
        align: PlaceholderVerticalAlign,
        content: @Composable () -> Unit,
    ) {
        val id = "p${placeholders.size}"
        val toSp = { px: Float -> (px / (env.density.density * env.density.fontScale)).sp }
        val placeholder = Placeholder(toSp(widthPx), toSp(heightPx), align)
        val start = out.length
        out.appendInlineContent(id, alternate)
        placeholders += AnnotatedString.Range(placeholder, start, out.length)
        inlineContent[id] = InlineTextContent(placeholder) { content() }
    }
}

/** Wraps text with a bidi isolate for a `dir` attribute. */
private fun isolate(text: String, dir: Dir?): String = when (dir) {
    null -> text
    Dir.Ltr -> "\u2066$text\u2069"
    Dir.Rtl -> "\u2067$text\u2069"
    Dir.Auto -> "\u2068$text\u2069"
}

/** The annotation centered above the base. */
@Composable
private fun RubyLayout(annotation: @Composable () -> Unit, base: @Composable () -> Unit) {
    Layout(contents = listOf(annotation, base)) { (a, b), constraints ->
        val loose = Constraints()
        val ap = a.first().measure(loose)
        val bp = b.first().measure(loose)
        val width = max(ap.width, bp.width).coerceAtMost(constraints.maxWidth)
        val height = constraints.maxHeight.takeIf { it != Constraints.Infinity } ?: (ap.height + bp.height)
        layout(width, height) {
            bp.placeRelative((width - bp.width) / 2, height - bp.height)
            ap.placeRelative((width - ap.width) / 2, height - bp.height - ap.height)
        }
    }
}

/** Draws [RichText] with its decorations and placeholders. */
@Composable
internal fun RichTextView(rich: RichText, style: TextStyle, modifier: Modifier = Modifier, softWrap: Boolean = true) {
    var layout by remember(rich) { mutableStateOf<TextLayoutResult?>(null) }
    val decorations = rich.decorations
    val drawModifier = if (decorations.isEmpty()) {
        Modifier
    } else {
        Modifier.drawBehind { layout?.let { drawDecorations(it, decorations) } }
    }
    BasicText(
        text = rich.text,
        modifier = modifier.then(drawModifier),
        style = style,
        softWrap = softWrap,
        inlineContent = rich.inlineContent,
        onTextLayout = { layout = it },
    )
}

private fun DrawScope.drawDecorations(layout: TextLayoutResult, decorations: List<Decoration>) {
    val length = layout.layoutInput.text.length
    for (d in decorations) {
        if (d.start >= d.end || d.end > length) continue
        val firstLine = layout.getLineForOffset(d.start)
        val lastLine = layout.getLineForOffset(d.end - 1)
        for (line in firstLine..lastLine) {
            val lineStart = max(d.start, layout.getLineStart(line))
            val lineEnd = minOf(d.end, layout.getLineEnd(line, visibleEnd = true))
            if (lineStart >= lineEnd) continue
            val a = layout.getHorizontalPosition(lineStart, usePrimaryDirection = true)
            val b = if (lineEnd == layout.getLineEnd(line)) {
                if (layout.getParagraphDirection(lineStart) == androidx.compose.ui.text.style.ResolvedTextDirection.Rtl) {
                    layout.getLineLeft(line)
                } else {
                    layout.getLineRight(line)
                }
            } else {
                layout.getHorizontalPosition(lineEnd, usePrimaryDirection = true)
            }
            val left = minOf(a, b)
            val right = max(a, b)
            if (right - left < 0.5f) continue
            val baseline = layout.getLineBaseline(line)
            val top = baseline - d.fontPx * 0.92f
            val bottom = baseline + d.fontPx * 0.3f
            val radius = CornerRadius(d.fontPx * 0.18f)
            val pad = d.fontPx * 0.04f
            val topLeft = Offset(left - pad, top)
            val size = Size(right - left + 2 * pad, bottom - top)
            d.fill?.let { drawRoundRect(it, topLeft, size, radius) }
            d.border?.let {
                val stroke = 1.dpPx(this)
                drawRoundRect(
                    color = it,
                    topLeft = topLeft + Offset(stroke / 2, stroke / 2),
                    size = Size(size.width - stroke, size.height - stroke),
                    cornerRadius = radius,
                    style = Stroke(
                        width = stroke,
                        pathEffect = if (d.dashed) PathEffect.dashPathEffect(floatArrayOf(3 * stroke, 2 * stroke)) else null,
                    ),
                )
            }
        }
    }
}

private fun Int.dpPx(scope: DrawScope): Float = this * scope.density

/** A paragraph of inlines with an accessible description for `title`, if any. */
@Composable
internal fun InlineParagraph(
    inlines: List<Inline>,
    style: TextStyle,
    modifier: Modifier = Modifier,
    softWrap: Boolean = true,
    description: String? = null,
) {
    val env = LocalPaintEnv.current
    val rich = remember(inlines, style, env) { InlineBuilder(env, style).add(inlines).build() }
    // A fixed line height would clip ruby and other placeholders, which grow their line.
    val effective = if (rich.hasPlaceholders && style.lineHeight.isSpecified) {
        style.copy(lineHeight = TextUnit.Unspecified)
    } else {
        style
    }
    val semantics = if (description != null) Modifier.semantics { contentDescription = description } else Modifier
    RichTextView(rich, effective, modifier.then(semantics), softWrap)
}

internal fun Float.roundPx(): Int = roundToInt()
