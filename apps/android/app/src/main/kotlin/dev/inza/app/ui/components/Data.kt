package dev.inza.app.ui.components

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.core.DueCounts
import dev.inza.app.ui.count
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

enum class BadgeKind { Neutral, New, Learn, Review, Warn, Suspended }

/** `.badge`; [dot] is the `.led` before the text, on by default for queue kinds. */
@Composable
fun Badge(
    text: String,
    kind: BadgeKind = BadgeKind.Neutral,
    modifier: Modifier = Modifier,
    dot: Boolean = kind == BadgeKind.New || kind == BadgeKind.Learn || kind == BadgeKind.Review,
) {
    val c = LocalInzaColors.current
    val (fg, bg) = when (kind) {
        BadgeKind.New -> c.easyInk to c.easy.copy(alpha = 0.12f)
        BadgeKind.Learn -> c.againInk to c.again.copy(alpha = 0.12f)
        BadgeKind.Review -> c.goodInk to c.good.copy(alpha = 0.12f)
        BadgeKind.Warn -> c.hardInk to c.hard.copy(alpha = 0.16f)
        BadgeKind.Suspended -> c.ink3 to Color.Transparent
        BadgeKind.Neutral -> c.ink2 to c.sunk
    }
    val shape = RoundedCornerShape(999.dp)
    Row(
        modifier
            .heightIn(min = 24.dp)
            .background(bg, shape)
            .then(if (kind == BadgeKind.Suspended) Modifier.border(1.dp, c.lineStrong, shape) else Modifier)
            .padding(horizontal = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (dot) Led(fg)
        T(text, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 13.sp), fg, maxLines = 1)
    }
}

/** New, learning, and due counts in their queue inks; a zero is quiet. [current] underlines one queue. */
@Composable
fun CountsRow(counts: DueCounts, cell: Dp = 44.dp, fontSize: Int = 15, current: Int = -1) {
    val c = LocalInzaColors.current
    val cells = listOf(counts.new to c.easyInk, counts.learning to c.againInk, counts.review to c.goodInk)
    Row(
        Modifier.clearAndSetSemantics {
            contentDescription = "${count(counts.new, "new card")}, ${counts.learning} learning, ${counts.review} due"
        },
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        cells.forEachIndexed { i, (n, color) ->
            val style = TextStyle(
                fontFamily = InzaFonts.ui,
                fontWeight = if (n == 0) FontWeight.Normal else FontWeight.SemiBold,
                fontSize = fontSize.sp,
                lineHeight = (fontSize + 9).sp,
                textAlign = TextAlign.End,
                fontFeatureSettings = "tnum",
            )
            // A count wider than the column (four digits and more at a large font) widens its cell, with
            // a gap before it so it does not run into its neighbour; it never breaks.
            Box(Modifier.widthIn(min = countCell(cell, fontSize)).padding(start = 8.dp), contentAlignment = Alignment.CenterEnd) {
                T(
                    "%,d".format(n),
                    style,
                    if (n == 0) c.ink3 else color,
                    if (i == current) Modifier.underline(color) else Modifier,
                    maxLines = 1,
                )
            }
        }
    }
}

/** The column legends above [CountsRow]s. */
@Composable
fun CountsHead(cell: Dp = 44.dp) {
    val c = LocalInzaColors.current
    Row(Modifier.clearAndSetSemantics {}, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for (label in listOf("New", "Lrn", "Due")) T(label, Type.legend, c.ink3, Modifier.width(countCell(cell, 15)), align = TextAlign.End)
    }
}

/**
 * A count column: [cell] wide, or wider when a large font needs it for a
 * legend or a three-digit count of [fontSize], so that neither breaks.
 */
@Composable
private fun countCell(cell: Dp, fontSize: Int): Dp {
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val widest = remember(measurer, density, fontSize) {
        val count = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = fontSize.sp, fontFeatureSettings = "tnum")
        maxOf(listOf("New", "Lrn", "Due").maxOf { measurer.measure(it, Type.legend).size.width }, measurer.measure("999", count).size.width)
    }
    return maxOf(cell, with(density) { widest.toDp() } + 4.dp)
}

private fun Modifier.underline(color: Color) = drawBehind {
    val h = 2.dp.toPx()
    drawRect(color, Offset(0f, size.height - h), Size(size.width, h))
}

/** `.deck-row`: a deck with its counts. */
@Composable
@OptIn(ExperimentalFoundationApi::class)
fun DeckRow(
    title: String,
    sub: String?,
    counts: DueCounts,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    selected: Boolean = false,
    onLongClick: (() -> Unit)? = null,
) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        modifier
            .focusRing(focused, c.focus, InzaTokens.r3)
            .fillMaxWidth()
            .clip(shape)
            .background(if (selected) c.hover else c.surface)
            .border(1.dp, if (selected) c.lineStrong else c.line, shape)
            // One gesture handler for tap and press-and-hold: a second one around the row never sees the press.
            .combinedClickable(interaction, indication = null, role = Role.Button, onLongClick = onLongClick, onClick = onClick)
            .semantics { this.selected = selected }
            .heightIn(min = 64.dp)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(title, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, lineHeight = 22.sp), c.ink, maxLines = 2)
            if (sub != null) T(sub, Type.meta, c.ink3, maxLines = 1)
        }
        CountsRow(counts)
    }
}

/** `.tabs`: underline tabs with counts. */
@Composable
fun Tabs(items: List<Pair<String, String?>>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    Row(
        modifier
            .fillMaxWidth()
            .drawBehind { drawRect(c.line, Offset(0f, size.height - 1.dp.toPx()), Size(size.width, 1.dp.toPx())) }
            .horizontalScroll(rememberScrollState()),
    ) {
        items.forEachIndexed { i, (label, n) ->
            val on = i == selected
            Row(
                Modifier
                    .heightIn(min = 44.dp)
                    .selectable(on, role = Role.Tab) { onSelect(i) }
                    .then(if (on) Modifier.underline(c.ink) else Modifier)
                    .padding(horizontal = 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                T(label, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 15.sp, lineHeight = 20.sp), if (on) c.ink else c.ink3, maxLines = 1)
                if (n != null) T(n, Type.legend.copy(fontFeatureSettings = "tnum"), if (on) c.ink2 else c.ink3, maxLines = 1)
            }
        }
    }
}

/** `.stat`: a legend above a value. */
@Composable
fun Stat(label: String, value: String, modifier: Modifier = Modifier, color: Color = LocalInzaColors.current.ink) {
    val c = LocalInzaColors.current
    Column(modifier.semantics(mergeDescendants = true) {}, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        T(label, Type.legend, c.ink3, maxLines = 1)
        T(value, Type.stat, color, maxLines = 1)
    }
}

/** `.meter`: a plain bar for a share of a whole. */
@Composable
fun Meter(fraction: Float, modifier: Modifier = Modifier, color: Color = LocalInzaColors.current.ink2) {
    val c = LocalInzaColors.current
    Box(
        modifier
            .fillMaxWidth()
            .height(6.dp)
            .clip(RoundedCornerShape(999.dp))
            .background(c.sunk)
            .drawBehind { drawRect(color, size = Size(size.width * fraction.coerceIn(0f, 1f), size.height)) },
    )
}
