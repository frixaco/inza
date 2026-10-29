package dev.inza.cardview

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.model.MaskState
import dev.inza.cardview.model.MediaKind
import dev.inza.cardview.model.MediaSlot
import dev.inza.cardview.model.OcclusionNode
import dev.inza.cardview.model.Shape
import dev.inza.cardview.theme.InzaColors
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

/**
 * Draws media. The app replaces [PlaceholderMediaRenderer] with views that
 * load assets from the media store and play audio and video.
 */
interface MediaRenderer {
    /** An image or video slot, filling [modifier]'s bounds. */
    @Composable
    fun Visual(slot: MediaSlot, modifier: Modifier)

    /** The image under occlusion masks, filling [modifier]'s bounds. */
    @Composable
    fun OcclusionImage(node: OcclusionNode, modifier: Modifier)
}

/** Native placeholders: a framed image with its alt text, a video frame with a play button. */
object PlaceholderMediaRenderer : MediaRenderer {
    @Composable
    override fun Visual(slot: MediaSlot, modifier: Modifier) {
        val colors = LocalInzaColors.current
        Box(
            modifier
                .clip(RoundedCornerShape(InzaTokens.r3))
                .background(colors.sunk)
                .border(1.dp, colors.line, RoundedCornerShape(InzaTokens.r3)),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.padding(16.dp),
            ) {
                if (slot.kind == MediaKind.Video) {
                    Box(
                        Modifier.size(52.dp).background(colors.surface, CircleShape).border(1.dp, colors.lineStrong, CircleShape),
                        contentAlignment = Alignment.Center,
                    ) { PlayGlyph(colors.ink, 18.dp) }
                } else {
                    ImageGlyph(colors.ink3)
                }
                val caption = if (slot.kind == MediaKind.Image) slot.alt else slot.label
                caption?.let { MediaCaption(it, colors.ink2) }
                MediaCaption(slot.src.substringAfterLast('/'), colors.ink3, mono = true)
            }
        }
    }

    @Composable
    override fun OcclusionImage(node: OcclusionNode, modifier: Modifier) {
        val colors = LocalInzaColors.current
        Box(modifier.background(colors.sunk), contentAlignment = Alignment.BottomStart) {
            Canvas(Modifier.fillMaxSize()) {
                // A quiet grid stands in for the picture so mask positions read.
                val step = size.width / 12f
                var x = step
                while (x < size.width) {
                    drawLine(colors.line, Offset(x, 0f), Offset(x, size.height), 1.dp.toPx())
                    x += step
                }
                var y = step
                while (y < size.height) {
                    drawLine(colors.line, Offset(0f, y), Offset(size.width, y), 1.dp.toPx())
                    y += step
                }
            }
            Column(Modifier.padding(10.dp)) {
                MediaCaption(node.alt, colors.ink2, align = TextAlign.Start)
                MediaCaption("${node.src.substringAfterLast('/')} · ${node.width}×${node.height}", colors.ink3, mono = true, align = TextAlign.Start)
            }
        }
    }
}

@Composable
private fun MediaCaption(text: String, color: Color, mono: Boolean = false, align: TextAlign = TextAlign.Center) {
    BasicText(
        text = text,
        style = TextStyle(
            fontFamily = if (mono) InzaFonts.mono else InzaFonts.ui,
            fontSize = if (mono) 11.sp else 13.sp,
            lineHeight = if (mono) 16.sp else 18.sp,
            color = color,
            textAlign = align,
        ),
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
    )
}

/**
 * An image or video in place, at the natural aspect ratio the core reports;
 * without one, images at 4:3 and videos at 16:9.
 */
@Composable
internal fun MediaView(slot: MediaSlot) {
    val env = LocalPaintEnv.current
    val w = slot.width
    val h = slot.height
    val ratio = when {
        w != null && h != null && w > 0 && h > 0 -> w.toFloat() / h
        slot.kind == MediaKind.Video -> 16f / 9f
        else -> 4f / 3f
    }
    val description = when (slot.kind) {
        MediaKind.Image -> slot.alt ?: "Image"
        else -> slot.label ?: "Video"
    }
    var modifier = Modifier
        .widthIn(max = if (slot.kind == MediaKind.Video) 480.dp else 360.dp)
        .fillMaxWidth()
        .aspectRatio(ratio)
        .semantics { contentDescription = description }
    if (slot.kind == MediaKind.Video) {
        modifier = modifier.clickable(role = Role.Button, onClickLabel = "Play") { env.hooks.onPlay(slot) }
    }
    env.hooks.media.Visual(slot, modifier)
}

/** A play control for audio (components.css `.btn--sm`). */
@Composable
internal fun AudioButton(slot: MediaSlot) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val shape = RoundedCornerShape(InzaTokens.r3)
    val label = slot.label
    Row(
        modifier = Modifier
            .height(InzaTokens.hSm)
            .clip(shape)
            .background(colors.surface)
            .border(1.dp, colors.lineStrong, shape)
            .clickable(role = Role.Button, onClickLabel = "Play") { env.hooks.onPlay(slot) }
            .semantics { contentDescription = "Play " + (label ?: "audio") }
            .padding(horizontal = if (label == null) 11.dp else 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        PlayGlyph(colors.ink, 12.dp)
        if (label != null) {
            BasicText(
                text = label,
                style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 14.sp, lineHeight = 20.sp, color = colors.ink),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** Note-level media: one row between the front and the answer. */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
internal fun MediaRow(slots: List<MediaSlot>) {
    Column(
        Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        val audio = slots.filter { it.kind == MediaKind.Audio }
        if (audio.isNotEmpty()) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)) {
                for (slot in audio) AudioButton(slot)
            }
        }
        for (slot in slots) if (slot.kind != MediaKind.Audio) MediaView(slot)
    }
}

@Composable
private fun PlayGlyph(color: Color, size: androidx.compose.ui.unit.Dp) {
    Canvas(Modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val path = Path().apply {
            moveTo(w * 0.18f, h * 0.08f)
            lineTo(w * 0.92f, h * 0.5f)
            lineTo(w * 0.18f, h * 0.92f)
            close()
        }
        drawPath(path, color)
    }
}

@Composable
private fun ImageGlyph(color: Color) {
    Canvas(Modifier.size(width = 36.dp, height = 28.dp)) {
        val stroke = 1.5.dp.toPx()
        drawRoundRect(color, style = Stroke(stroke), cornerRadius = androidx.compose.ui.geometry.CornerRadius(3.dp.toPx()))
        drawCircle(color, radius = size.height * 0.1f, center = Offset(size.width * 0.7f, size.height * 0.32f))
        val path = Path().apply {
            moveTo(size.width * 0.12f, size.height * 0.82f)
            lineTo(size.width * 0.4f, size.height * 0.45f)
            lineTo(size.width * 0.6f, size.height * 0.68f)
            lineTo(size.width * 0.72f, size.height * 0.56f)
            lineTo(size.width * 0.88f, size.height * 0.82f)
        }
        drawPath(path, color, style = Stroke(stroke, cap = StrokeCap.Round))
    }
}

/** An occlusion image with its masks drawn in their state. */
@Composable
internal fun OcclusionView(node: OcclusionNode) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val ratio = if (node.height > 0) node.width.toFloat() / node.height else 1f
    val shape = RoundedCornerShape(InzaTokens.r3)
    Box(
        Modifier
            .widthIn(max = 640.dp)
            .fillMaxWidth()
            .aspectRatio(ratio)
            .clip(shape)
            .border(1.dp, colors.line, shape)
            .semantics { contentDescription = node.alt },
    ) {
        env.hooks.media.OcclusionImage(node, Modifier.fillMaxSize())
        Canvas(Modifier.fillMaxSize()) {
            val scale = size.width / node.width.coerceAtLeast(1)
            clipRect {
                // Covered masks first, so the active mask's outline stays on top.
                val ordered = node.masks.sortedBy { if (it.active) 1 else 0 }
                for (mask in ordered) {
                    for (shape in mask.shapes) {
                        drawMask(shapePath(shape, scale), mask.state, mask.active, colors)
                    }
                }
            }
        }
    }
}

private fun shapePath(shape: Shape, scale: Float): Path = Path().apply {
    when (shape) {
        is Shape.Rect -> addRect(
            androidx.compose.ui.geometry.Rect(
                Offset(shape.x.toFloat() * scale, shape.y.toFloat() * scale),
                Size(shape.w.toFloat() * scale, shape.h.toFloat() * scale),
            ),
        )
        is Shape.Ellipse -> addOval(
            androidx.compose.ui.geometry.Rect(
                Offset(shape.x.toFloat() * scale, shape.y.toFloat() * scale),
                Size(shape.w.toFloat() * scale, shape.h.toFloat() * scale),
            ),
        )
        is Shape.Polygon -> {
            shape.points.forEachIndexed { i, p ->
                val x = p.x.toFloat() * scale
                val y = p.y.toFloat() * scale
                if (i == 0) moveTo(x, y) else lineTo(x, y)
            }
            close()
        }
    }
}

/**
 * Covered: an opaque neutral fill. Active (asked, before the reveal): solid
 * ink with the focus ring, the design system's one use of orange on controls.
 * Uncovered: nothing, except a dashed focus outline on the asked mask.
 */
private fun DrawScope.drawMask(path: Path, state: MaskState, active: Boolean, colors: InzaColors) {
    val stroke = 2.dp.toPx()
    when (state) {
        MaskState.Covered -> {
            drawPath(path, colors.heat2)
            drawPath(path, colors.surface.copy(alpha = 0.6f), style = Stroke(1.dp.toPx()))
        }
        MaskState.Active -> {
            drawPath(path, colors.ink)
            drawPath(path, colors.focus, style = Stroke(stroke))
        }
        MaskState.Uncovered -> if (active) {
            withTransform({}) {
                drawPath(
                    path,
                    colors.focus,
                    style = Stroke(stroke, pathEffect = PathEffect.dashPathEffect(floatArrayOf(4 * stroke, 2.5f * stroke))),
                )
            }
        }
    }
}
