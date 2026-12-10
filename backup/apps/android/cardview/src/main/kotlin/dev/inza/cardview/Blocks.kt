package dev.inza.cardview

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.layout.AlignmentLine
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.tracing.trace
import dev.inza.cardview.model.Block
import dev.inza.cardview.model.BlockAttrs
import dev.inza.cardview.model.DefinitionKind
import dev.inza.cardview.model.Dir
import dev.inza.cardview.model.Inline
import dev.inza.cardview.model.TableCell
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.colorShades
import kotlin.math.max

/** The style and alignment blocks inherit from their container. */
internal data class BlockCtx(val style: TextStyle, val centered: Boolean, val dir: Dir? = null) {
    /** Applies a block's `lang` and `dir`. */
    fun with(attrs: BlockAttrs): BlockCtx {
        var ctx = this
        attrs.lang?.let { ctx = ctx.copy(style = ctx.style.copy(localeList = LocaleList(it))) }
        attrs.dir?.let { ctx = ctx.copy(dir = it) }
        return ctx
    }

    fun textStyle(): TextStyle = style.copy(
        textAlign = if (centered) TextAlign.Center else TextAlign.Start,
        textDirection = when (dir) {
            Dir.Ltr -> TextDirection.Ltr
            Dir.Rtl -> TextDirection.Rtl
            Dir.Auto, null -> TextDirection.Content
        },
    )
}

@Composable
internal fun BlocksView(blocks: List<Block>, ctx: BlockCtx, modifier: Modifier = Modifier) {
    // Uncentered blocks span the width, so `dir="rtl"` content starts at the right edge.
    Column(
        modifier = if (ctx.centered) modifier else modifier.fillMaxWidth(),
        horizontalAlignment = if (ctx.centered) Alignment.CenterHorizontally else Alignment.Start,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        for (block in blocks) BlockView(block, ctx)
    }
}

@Composable
private fun BlockView(block: Block, parent: BlockCtx) {
    val env = LocalPaintEnv.current
    when (block) {
        is Block.Paragraph -> {
            val ctx = parent.with(block.attrs)
            Directional(ctx.dir) {
                InlineParagraph(block.inlines, ctx.textStyle(), description = block.attrs.title)
            }
        }
        is Block.Heading -> {
            val ctx = parent.with(block.attrs)
            val (size, line) = when (block.level) {
                1 -> 28.sp to 34.sp
                2 -> 24.sp to 30.sp
                3 -> 20.sp to 26.sp
                4 -> 18.sp to 24.sp
                5 -> 16.sp to 22.sp
                else -> 14.sp to 20.sp
            }
            val style = ctx.textStyle().copy(
                fontSize = size,
                lineHeight = line,
                fontWeight = if (block.level <= 2) FontWeight.Medium else FontWeight.Bold,
                color = env.colors.ink,
            )
            InlineParagraph(block.inlines, style, description = block.attrs.title)
        }
        is Block.Blockquote -> {
            val ctx = parent.with(block.attrs).let { it.copy(style = it.style.copy(color = env.colors.ink2)) }
            val bar = env.colors.lineStrong
            Directional(ctx.dir) {
                BlocksView(
                    block.blocks,
                    ctx.copy(centered = false),
                    Modifier
                        .drawBehind {
                            val w = 3.dp.toPx()
                            val x = if (layoutDirection == LayoutDirection.Rtl) size.width - w else 0f
                            drawRoundRect(bar, Offset(x, 0f), Size(w, size.height), CornerRadius(w / 2))
                        }
                        .padding(start = 15.dp),
                )
            }
        }
        is Block.Div -> {
            val ctx = parent.with(block.attrs)
            Directional(ctx.dir) { BlocksView(block.blocks, ctx) }
        }
        is Block.CodeBlock -> CodeBlockView(block, parent.with(block.attrs))
        is Block.ListBlock -> {
            val ctx = parent.with(block.attrs).copy(centered = false)
            Directional(ctx.dir) {
                MarkerList(
                    markers = block.items.map { it.marker },
                    markerStyle = ctx.textStyle().copy(
                        color = env.colors.ink3,
                        textAlign = TextAlign.End,
                        fontFeatureSettings = "tnum",
                    ),
                ) { index ->
                    val item = block.items[index]
                    BlocksView(item.blocks, ctx.with(item.attrs))
                }
            }
        }
        is Block.DefinitionList -> {
            val ctx = parent.with(block.attrs).copy(centered = false)
            Directional(ctx.dir) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (entry in block.entries) {
                        val entryCtx = ctx.with(entry.attrs)
                        when (entry.kind) {
                            DefinitionKind.Term -> BlocksView(
                                entry.blocks,
                                entryCtx.copy(style = entryCtx.style.copy(fontWeight = FontWeight.Bold)),
                                Modifier.padding(top = 4.dp),
                            )
                            DefinitionKind.Description -> BlocksView(
                                entry.blocks,
                                entryCtx.copy(style = entryCtx.style.copy(color = env.colors.ink2)),
                                Modifier.padding(start = 24.dp),
                            )
                        }
                    }
                }
            }
        }
        is Block.Table -> TableView(block, parent.with(block.attrs))
        is Block.Math -> {
            val style = parent.with(block.attrs).textStyle()
            val metrics = remember(block, style, env) {
                env.hooks.math.measure(block.mathml, display = true, style = style, env = env)
            }
            val color = block.style.color?.let { colorShades(it, env.colors.dark).text }
            env.hooks.math.Draw(block.mathml, display = true, metrics = metrics, style = style, color = color)
        }
        Block.Rule -> Box(
            Modifier
                .padding(vertical = 6.dp)
                .fillMaxWidth()
                .height(1.dp)
                .background(env.colors.line),
        )
    }
}

/** Lays out content right to left for `dir="rtl"`, so markers and bars mirror. */
@Composable
internal fun Directional(dir: Dir?, content: @Composable () -> Unit) {
    when (dir) {
        Dir.Rtl -> CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Rtl, content = content)
        Dir.Ltr -> CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr, content = content)
        else -> content()
    }
}

@Composable
private fun CodeBlockView(block: Block.CodeBlock, ctx: BlockCtx) {
    val env = LocalPaintEnv.current
    // A trailing newline would draw an empty line.
    val inlines = remember(block) {
        val last = block.inlines.lastOrNull()
        if (last is Inline.Text && last.text.endsWith("\n")) {
            block.inlines.dropLast(1) + last.copy(text = last.text.dropLast(1))
        } else {
            block.inlines
        }
    }
    val style = ctx.style.copy(
        fontFamily = InzaFonts.mono,
        fontWeight = FontWeight.Normal,
        fontSize = 14.sp,
        lineHeight = 21.sp,
        color = env.colors.ink,
        textAlign = TextAlign.Start,
        textDirection = TextDirection.Ltr,
    )
    CompositionLocalProvider(LocalLayoutDirection provides LayoutDirection.Ltr) {
        Box(
            Modifier
                .fillMaxWidth()
                .background(env.colors.sunk, RoundedCornerShape(InzaTokens.r2))
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 14.dp, vertical = 12.dp),
        ) {
            InlineParagraph(inlines, style, softWrap = false)
        }
    }
}

/** A list: markers in one column, end-aligned, on the first baseline of each item. */
@Composable
private fun MarkerList(
    markers: List<String>,
    markerStyle: TextStyle,
    item: @Composable (Int) -> Unit,
) {
    Layout(
        contents = listOf(
            { for (marker in markers) BasicText(marker, style = markerStyle) },
            { for (index in markers.indices) Box { item(index) } },
        ),
    ) { (markerMeasurables, itemMeasurables), constraints ->
        val gap = 10.dp.roundToPx()
        val itemGap = 4.dp.roundToPx()
        val markerPlaceables = markerMeasurables.map { it.measure(Constraints()) }
        val markerWidth = markerPlaceables.maxOfOrNull { it.width } ?: 0
        val itemMax = if (constraints.hasBoundedWidth) max(0, constraints.maxWidth - markerWidth - gap) else Constraints.Infinity
        val itemPlaceables = itemMeasurables.map { it.measure(Constraints(maxWidth = itemMax)) }
        val rows = itemPlaceables.indices.map { i ->
            val item = itemPlaceables[i]
            val marker = markerPlaceables[i]
            val itemBaseline = item[FirstBaseline]
            val markerBaseline = marker[FirstBaseline]
            val markerShift = if (itemBaseline != AlignmentLine.Unspecified && markerBaseline != AlignmentLine.Unspecified) {
                itemBaseline - markerBaseline
            } else {
                0
            }
            markerShift to max(item.height, marker.height + markerShift)
        }
        val contentWidth = markerWidth + gap + (itemPlaceables.maxOfOrNull { it.width } ?: 0)
        val width = if (constraints.hasBoundedWidth) minOf(constraints.maxWidth, contentWidth) else contentWidth
        val height = rows.sumOf { it.second } + itemGap * max(0, rows.size - 1)
        layout(width, height) {
            var y = 0
            for (i in rows.indices) {
                val (shift, rowHeight) = rows[i]
                val marker = markerPlaceables[i]
                marker.placeRelative(markerWidth - marker.width, y + max(0, shift))
                itemPlaceables[i].placeRelative(markerWidth + gap, y)
                y += rowHeight + itemGap
            }
        }
    }
}

/** One cell placed on the table grid. */
private class GridCell(val cell: TableCell, val row: Int, val header: Boolean)

/** A table on a grid with column and row spans, drawn with hairline rules. */
@Composable
private fun TableView(table: Block.Table, ctx: BlockCtx) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val cellStyle = ctx.style.copy(
        fontSize = if (ctx.style.fontSize.value > 18f) 18.sp else ctx.style.fontSize,
        lineHeight = 26.sp,
        fontWeight = FontWeight.Normal,
    )
    // The face's first MAX_TABLE_CELLS cells, in document order; `cut` counts the rest of this table.
    val (cells, cut) = remember(table, env) {
        val out = mutableListOf<GridCell>()
        var cut = 0
        var row = 0
        for ((group, header) in listOf(table.head to true, table.body to false, table.foot to false)) {
            for (tableRow in group) {
                for (cell in tableRow.cells) {
                    if (env.tableCellsLeft > 0) {
                        env.tableCellsLeft--
                        out += GridCell(cell, row, header)
                    } else {
                        cut++
                    }
                }
                row++
            }
        }
        out to cut
    }
    val rowCount = cells.maxOfOrNull { it.row + it.cell.rowspan.coerceAtLeast(1) } ?: 0
    val columns = if (cut == 0) max(table.columns, cells.maxOfOrNull { it.cell.column + it.cell.colspan } ?: 0) else cells.maxOfOrNull { it.cell.column + it.cell.colspan } ?: 0
    val headerRows = table.head.size
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (table.caption.isNotEmpty()) {
            BlocksView(
                table.caption,
                BlockCtx(
                    ctx.style.copy(fontFamily = InzaFonts.ui, fontSize = 14.sp, lineHeight = 20.sp, color = colors.ink3, fontWeight = FontWeight.Medium),
                    centered = true,
                    dir = ctx.dir,
                ),
            )
        }
        BoxWithConstraints {
            val available = constraints.maxWidth
            val grid = remember { TableGrid() }
            Box(Modifier.horizontalScroll(rememberScrollState())) {
                Layout(
                    content = {
                        for (gridCell in cells) {
                            val cell = gridCell.cell
                            val style = if (cell.header) cellStyle.copy(fontWeight = FontWeight.Bold) else cellStyle
                            BlocksView(
                                cell.blocks,
                                BlockCtx(style, centered = cell.header || cell.colspan > 1, dir = ctx.dir).with(cell.attrs),
                                Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                            )
                        }
                    },
                    modifier = Modifier.drawBehind {
                        val line = 1.dp.toPx()
                        for ((i, rect) in grid.rects.withIndex()) {
                            if (cells[i].header && cells[i].cell.blocks.isNotEmpty()) drawRect(colors.sunk, rect.topLeft, rect.size)
                        }
                        for (rect in grid.rects) {
                            drawRect(colors.line, rect.topLeft, Size(rect.width, line))
                            drawRect(colors.line, rect.topLeft, Size(line, rect.height))
                        }
                        drawRect(colors.line, Offset(0f, size.height - line), Size(size.width, line))
                        drawRect(colors.line, Offset(size.width - line, 0f), Size(line, size.height))
                        if (headerRows > 0) {
                            drawRect(colors.lineStrong, Offset(0f, grid.headerBottom - line), Size(size.width, line))
                        }
                    },
                ) { measurables, _ -> trace("card.table") {
                    val n = columns.coerceAtLeast(1)
                    // Each column's width from its cells' widths: single-column cells first, then spans
                    // spread what they still need.
                    fun columnWidths(cellWidth: (Int) -> Int): IntArray {
                        val w = IntArray(n)
                        for (pass in 0..1) {
                            for ((i, gridCell) in cells.withIndex()) {
                                val c = gridCell.cell
                                val span = c.colspan.coerceAtLeast(1)
                                if ((span == 1) != (pass == 0)) continue
                                val range = c.column until minOf(n, c.column + span)
                                if (range.isEmpty()) continue
                                val need = cellWidth(i) - range.sumOf { w[it] }
                                if (need > 0) {
                                    val extra = need / range.count() + 1
                                    for (col in range) w[col] += extra
                                }
                            }
                        }
                        return w
                    }
                    val maxW = columnWidths { measurables[it].maxIntrinsicWidth(Constraints.Infinity) }
                    // Min-content widths cost far more to measure (every line break), and only matter
                    // when the table does not fit at its natural width: a long table of short cells skips them.
                    val widths = if (maxW.sum() <= available) {
                        maxW
                    } else {
                        val minW = columnWidths { measurables[it].minIntrinsicWidth(Constraints.Infinity) }
                        for (col in 0 until n) maxW[col] = max(maxW[col], minW[col])
                        val sumMin = minW.sum()
                        val sumMax = maxW.sum()
                        when {
                            sumMax <= available -> maxW
                            sumMin >= available -> minW
                            else -> IntArray(n) { col ->
                                minW[col] + ((maxW[col] - minW[col]).toLong() * (available - sumMin) / (sumMax - sumMin)).toInt()
                            }
                        }
                    }
                    val x = IntArray(n + 1).also { for (col in 0 until n) it[col + 1] = it[col] + widths[col] }
                    val placeables = measurables.mapIndexed { i, m ->
                        val c = cells[i].cell
                        val w = x[minOf(n, c.column + c.colspan.coerceAtLeast(1))] - x[minOf(n, c.column)]
                        m.measure(Constraints.fixedWidth(max(0, w)))
                    }
                    val rowHeights = IntArray(rowCount)
                    for (pass in 0..1) {
                        for ((i, gridCell) in cells.withIndex()) {
                            val span = gridCell.cell.rowspan.coerceAtLeast(1)
                            if ((span == 1) != (pass == 0)) continue
                            val range = gridCell.row until minOf(rowCount, gridCell.row + span)
                            val have = range.sumOf { rowHeights[it] }
                            val need = placeables[i].height
                            if (need > have) rowHeights[range.last] += need - have
                        }
                    }
                    val y = IntArray(rowCount + 1).also { for (r in 0 until rowCount) it[r + 1] = it[r] + rowHeights[r] }
                    grid.rects = cells.map { gridCell ->
                        val c = gridCell.cell
                        val left = x[minOf(n, c.column)]
                        val right = x[minOf(n, c.column + c.colspan.coerceAtLeast(1))]
                        val top = y[gridCell.row]
                        val bottom = y[minOf(rowCount, gridCell.row + c.rowspan.coerceAtLeast(1))]
                        Rect(left.toFloat(), top.toFloat(), right.toFloat(), bottom.toFloat())
                    }
                    grid.headerBottom = y[minOf(rowCount, headerRows)].toFloat()
                    layout(x[n], y[rowCount]) {
                        for ((i, p) in placeables.withIndex()) {
                            val rect = grid.rects[i]
                            // Cells are vertically centered, as in browsers.
                            p.place(rect.left.toInt(), rect.top.toInt() + ((rect.height - p.height) / 2).toInt())
                        }
                    }
                } }
            }
        }
        if (cut > 0) {
            BasicText(
                if (cut == 1) "1 more cell of this table is not shown." else "$cut more cells of this table are not shown.",
                style = ctx.style.copy(fontFamily = InzaFonts.ui, fontSize = 14.sp, lineHeight = 20.sp, color = colors.ink3, fontWeight = FontWeight.Normal),
            )
        }
    }
}

/** Cell rectangles from the last layout, for drawing rules. */
private class TableGrid {
    var rects: List<Rect> = emptyList()
    var headerBottom: Float = 0f
}
