package dev.inza.cardview

import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.fonts.Font
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.TextUnit
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.float
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.max

/** Inza's MathML layout engine as the platform provides it (the Rust core through FFI). */
interface MathEngine {
    /** `MathLayout` JSON (crates/math) for [mathml] at [fontSizePx], or null when it cannot be laid out. */
    fun layout(mathml: String, fontSizePx: Float): String?

    /** The OpenType MATH font that the layout's glyph IDs refer to. */
    fun fontBytes(): ByteArray
}

/** One laid-out formula, in px, origin at the top-left, baseline at [ascent]. */
class MathBox(
    val width: Float,
    val ascent: Float,
    val descent: Float,
    val glyphs: List<Glyph>,
    val rules: List<Rule>,
    val texts: List<Run>,
) {
    class Glyph(val id: Int, val x: Float, val y: Float, val size: Float)
    class Rule(val x: Float, val y: Float, val w: Float, val h: Float)
    class Run(val text: String, val x: Float, val y: Float, val width: Float, val size: Float, val bold: Boolean, val italic: Boolean)

    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        /** Decodes `MathLayout` JSON: items are externally tagged (`{"Glyph": {...}}`). */
        fun parse(text: String): MathBox {
            val root = json.parseToJsonElement(text).jsonObject
            fun JsonObject.f(name: String) = getValue(name).jsonPrimitive.float
            val glyphs = mutableListOf<Glyph>()
            val rules = mutableListOf<Rule>()
            val runs = mutableListOf<Run>()
            for (item in root.getValue("items").jsonArray) {
                val (tag, body) = item.jsonObject.entries.single()
                val o = body.jsonObject
                when (tag) {
                    "Glyph" -> glyphs += Glyph(o.getValue("glyph_id").jsonPrimitive.int, o.f("x"), o.f("y"), o.f("font_size"))
                    "Rule" -> rules += Rule(o.f("x"), o.f("y"), o.f("width"), o.f("height"))
                    "Text" -> runs += Run(
                        o.getValue("text").jsonPrimitive.content, o.f("x"), o.f("y"), o.f("width"), o.f("font_size"),
                        o.getValue("bold").jsonPrimitive.boolean, o.getValue("italic").jsonPrimitive.boolean,
                    )
                }
            }
            return MathBox(root.f("width"), root.f("ascent"), root.f("descent"), glyphs, rules, runs)
        }
    }
}

/**
 * Draws math from the core's layout engine: glyphs of the bundled math font
 * by glyph ID, rules, and fallback text runs. On API 31+ glyphs go through
 * `Canvas.drawGlyphs` with a `Font` built from the font bytes. Older
 * releases have no public glyph-ID drawing, so glyphs that the font maps
 * from a code point are drawn as text; unmapped glyphs (stretched
 * delimiter parts, size variants) are left out there.
 *
 * Inline math is aligned on the text baseline: its placeholder is centered
 * on the text (`TextCenter`), and is tall enough that the formula's
 * baseline lands on the text baseline.
 */
class GlyphMathPainter(private val engine: MathEngine) : MathPainter {
    private val cache = object : LinkedHashMap<Pair<String, Float>, MathBox?>(64, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Pair<String, Float>, MathBox?>?) = size > 256
    }

    private val glyphFont: GlyphFont by lazy { GlyphFont(engine.fontBytes()) }

    private fun box(mathml: String, fontPx: Float): MathBox? = synchronized(cache) {
        cache.getOrPut(mathml to fontPx) {
            runCatching { engine.layout(mathml, fontPx)?.let(MathBox::parse) }.getOrNull()
        }
    }

    override fun measure(mathml: String, display: Boolean, style: TextStyle, density: Density, measurer: TextMeasurer): MathMetrics {
        val fontPx = with(density) { style.fontSize.toPx() }
        val box = box(mathml, fontPx)
            ?: return PlaceholderMathPainter.measure(mathml, display, style, density, measurer)
        if (display) return MathMetrics(box.width, box.ascent + box.descent, box.ascent, box)
        // The text line's ascent and descent at this style: the placeholder is centered on them.
        val probe = measurer.measure("x", style.copy(lineHeight = TextUnit.Unspecified), softWrap = false, maxLines = 1)
        val textCenter = probe.size.height / 2f - probe.firstBaseline // below the baseline: positive
        val half = max(box.ascent + textCenter, box.descent - textCenter)
        return MathMetrics(box.width, 2 * half, half - textCenter, box)
    }

    @Composable
    override fun Draw(mathml: String, display: Boolean, metrics: MathMetrics, style: TextStyle, color: Color?) {
        val box = metrics.layout as? MathBox
        if (box == null) {
            PlaceholderMathPainter.Draw(mathml, display, metrics, style, color)
            return
        }
        val ink = color ?: style.color.takeIf { it != Color.Unspecified } ?: LocalInzaColors.current.ink
        val top = metrics.baselinePx - box.ascent
        val draw: DrawScope.() -> Unit = { drawMath(box, top, ink) }
        if (!display) {
            Canvas(Modifier.fillMaxSize().semantics { contentDescription = "Math" }, onDraw = draw)
            return
        }
        val size = with(LocalDensity.current) { DpSize(metrics.widthPx.toDp(), metrics.heightPx.toDp()) }
        Box(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), contentAlignment = Alignment.Center) {
            Canvas(Modifier.size(size).semantics { contentDescription = "Math" }, onDraw = draw)
        }
    }

    private fun DrawScope.drawMath(box: MathBox, top: Float, ink: Color) {
        for (r in box.rules) {
            drawRect(ink, Offset(r.x, top + r.y), Size(r.w, r.h))
        }
        drawIntoCanvas { canvas ->
            val c = canvas.nativeCanvas
            val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { this.color = ink.toArgb() }
            glyphFont.draw(c, box.glyphs, top, paint)
            for (run in box.texts) {
                val p = Paint(paint).apply {
                    textSize = run.size
                    typeface = Typeface.create(
                        Typeface.SERIF,
                        when {
                            run.bold && run.italic -> Typeface.BOLD_ITALIC
                            run.bold -> Typeface.BOLD
                            run.italic -> Typeface.ITALIC
                            else -> Typeface.NORMAL
                        },
                    )
                }
                val natural = p.measureText(run.text)
                // The layout reserved an estimated advance: fit the run to it.
                if (natural > 0f && run.width > 0f) p.textScaleX = (run.width / natural).coerceIn(0.6f, 1.6f)
                c.drawText(run.text, run.x, top + run.y, p)
            }
        }
    }
}

/** The math font, drawn by glyph ID. */
private class GlyphFont(private val bytes: ByteArray) {
    private val font: Any? by lazy {
        if (Build.VERSION.SDK_INT >= 31) buildFont(bytes) else null
    }

    /** Fallback before API 31: the font as a typeface and its cmap reversed (glyph → code point). */
    private val fallback: Pair<Typeface, Map<Int, Int>>? by lazy {
        runCatching {
            val file = File.createTempFile("inza-math", ".otf").apply { writeBytes(bytes); deleteOnExit() }
            Typeface.createFromFile(file) to reverseCmap(bytes)
        }.getOrNull()
    }

    fun draw(canvas: android.graphics.Canvas, glyphs: List<MathBox.Glyph>, top: Float, paint: Paint) {
        if (glyphs.isEmpty()) return
        val f = font
        if (Build.VERSION.SDK_INT >= 31 && f != null) {
            // One call per font size (scripts are smaller).
            for ((size, group) in glyphs.groupBy { it.size }) {
                drawGlyphs31(canvas, group, top, paint, size, f)
            }
            return
        }
        val (typeface, cmap) = fallback ?: return
        val p = Paint(paint).apply { this.typeface = typeface }
        for (g in glyphs) {
            val cp = cmap[g.id] ?: continue
            p.textSize = g.size
            canvas.drawText(String(Character.toChars(cp)), g.x, top + g.y, p)
        }
    }

    @RequiresApi(31)
    private fun buildFont(bytes: ByteArray): Any? = runCatching {
        val buffer = ByteBuffer.allocateDirect(bytes.size).order(ByteOrder.nativeOrder()).put(bytes)
        buffer.flip()
        Font.Builder(buffer).build()
    }.getOrNull()

    @RequiresApi(31)
    private fun drawGlyphs31(canvas: android.graphics.Canvas, group: List<MathBox.Glyph>, top: Float, paint: Paint, size: Float, font: Any) {
        val ids = IntArray(group.size) { group[it].id }
        val positions = FloatArray(group.size * 2)
        for ((i, g) in group.withIndex()) {
            positions[2 * i] = g.x
            positions[2 * i + 1] = top + g.y
        }
        val p = Paint(paint).apply { textSize = size }
        canvas.drawGlyphs(ids, 0, positions, 0, group.size, font as Font, p)
    }
}

/** Glyph ID → code point from the font's Unicode cmap (format 12 or 4). */
internal fun reverseCmap(font: ByteArray): Map<Int, Int> {
    val b = ByteBuffer.wrap(font).order(ByteOrder.BIG_ENDIAN)
    fun u16(at: Int) = b.getShort(at).toInt() and 0xFFFF
    fun u32(at: Int) = b.getInt(at).toLong() and 0xFFFFFFFFL
    val tables = u16(4)
    var cmap = -1
    for (i in 0 until tables) {
        val rec = 12 + 16 * i
        if (b.getInt(rec) == 0x636d6170) cmap = u32(rec + 8).toInt() // 'cmap'
    }
    if (cmap < 0) return emptyMap()
    var best = -1
    var bestFormat = 0
    for (i in 0 until u16(cmap + 2)) {
        val rec = cmap + 4 + 8 * i
        val platform = u16(rec)
        val sub = cmap + u32(rec + 4).toInt()
        val format = u16(sub)
        val unicode = platform == 0 || platform == 3
        if (unicode && (format == 12 || (format == 4 && bestFormat != 12))) {
            best = sub
            bestFormat = format
        }
    }
    val out = HashMap<Int, Int>()
    when (bestFormat) {
        12 -> {
            val groups = u32(best + 12).toInt()
            for (g in 0 until groups) {
                val at = best + 16 + 12 * g
                val start = u32(at).toInt()
                val end = u32(at + 4).toInt()
                val glyph = u32(at + 8).toInt()
                for (cp in start..end) out.putIfAbsent(glyph + (cp - start), cp)
            }
        }
        4 -> {
            val segX2 = u16(best + 6)
            val ends = best + 14
            val starts = ends + segX2 + 2
            val deltas = starts + segX2
            val ranges = deltas + segX2
            for (s in 0 until segX2 / 2) {
                val end = u16(ends + 2 * s)
                val start = u16(starts + 2 * s)
                val delta = b.getShort(deltas + 2 * s).toInt()
                val rangeOffset = u16(ranges + 2 * s)
                if (start == 0xFFFF) continue
                for (cp in start..end) {
                    val glyph = if (rangeOffset == 0) {
                        (cp + delta) and 0xFFFF
                    } else {
                        val at = ranges + 2 * s + rangeOffset + 2 * (cp - start)
                        val g = u16(at)
                        if (g == 0) 0 else (g + delta) and 0xFFFF
                    }
                    if (glyph != 0) out.putIfAbsent(glyph, cp)
                }
            }
        }
    }
    return out
}
