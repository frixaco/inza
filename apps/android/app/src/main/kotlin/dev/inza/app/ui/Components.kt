package dev.inza.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import dev.inza.app.core.DueCounts
import dev.inza.cardview.theme.InzaColors
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

// The design system's components (design-system/components.css) for the
// app's screens. Plain controls: a light surface, a 1px border, 10px
// corners. Colour appears only for grades and queues.

object Type {
    val legend = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 18.sp)
    val meta = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 18.sp)
    val title = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 28.sp, lineHeight = 34.sp, letterSpacing = (-0.015).em)
    val heading = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 20.sp, lineHeight = 26.sp, letterSpacing = (-0.01).em)
    val body = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 16.sp, lineHeight = 24.sp)
    val small = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 14.sp, lineHeight = 20.sp)
    val num = TextStyle(fontFamily = InzaFonts.mono, fontWeight = FontWeight.Normal, fontSize = 15.sp, lineHeight = 22.sp, fontFeatureSettings = "tnum")
}

@Composable
fun T(text: String, style: TextStyle, color: Color = LocalInzaColors.current.ink, modifier: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE, align: TextAlign? = null) {
    BasicText(
        text,
        modifier,
        style = style.copy(color = color, textAlign = align ?: style.textAlign),
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
    )
}

enum class BtnKind { Default, Solid, Ghost, Danger }
enum class BtnSize(val height: Dp, val pad: Dp, val font: Float) { Sm(36.dp, 12.dp, 14f), Md(44.dp, 16.dp, 15f), Lg(52.dp, 20.dp, 16f), Xl(60.dp, 24.dp, 17f) }

/** `.btn`: one primary (Solid) per screen. */
@Composable
fun Btn(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    kind: BtnKind = BtnKind.Default,
    size: BtnSize = BtnSize.Md,
    enabled: Boolean = true,
    selected: Boolean = false,
    trailing: String? = null,
) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    var face = when (kind) {
        BtnKind.Solid -> c.ink
        BtnKind.Ghost -> Color.Transparent
        else -> c.surface
    }
    var edge = when (kind) {
        BtnKind.Solid -> c.ink
        BtnKind.Ghost -> Color.Transparent
        else -> c.lineStrong
    }
    var legend = when (kind) {
        BtnKind.Solid -> c.bg
        BtnKind.Ghost -> c.ink2
        BtnKind.Danger -> c.againInk
        BtnKind.Default -> c.ink
    }
    if (selected) {
        face = c.ink; edge = c.ink; legend = c.bg
    }
    if (pressed) face = if (kind == BtnKind.Solid || selected) c.ink.copy(alpha = 0.76f).compositeOver(c.bg) else c.sunk
    if (!enabled) {
        if (kind != BtnKind.Ghost) {
            face = c.sunk; edge = c.line
        }
        legend = c.ink3
    }
    Row(
        modifier
            .semantics { if (selected) this.selected = true }
            .heightIn(min = 44.dp)
            .then(if (kind != BtnKind.Ghost && enabled && !pressed) Modifier.shadow(0.5.dp, shape, clip = false) else Modifier)
            .height(size.height)
            .clip(shape)
            .background(face)
            .border(1.dp, edge, shape)
            .clickable(interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = size.pad),
        horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        T(
            text,
            TextStyle(
                fontFamily = InzaFonts.ui,
                fontWeight = if (kind == BtnKind.Solid) FontWeight.SemiBold else FontWeight.Medium,
                fontSize = size.font.sp,
                lineHeight = 20.sp,
            ),
            legend,
            maxLines = 1,
        )
        if (trailing != null) T(trailing, Type.legend, legend.copy(alpha = 0.7f), maxLines = 1)
    }
}

/** The four grades, Good primary and wider (`.grades`). */
@Composable
fun GradeBar(intervals: List<String?>, onGrade: (Int) -> Unit, modifier: Modifier = Modifier, showKeys: Boolean = false) {
    val c = LocalInzaColors.current
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf("Again", "Hard", "Good", "Easy").forEachIndexed { i, label ->
            GradeButton(i + 1, label, intervals.getOrNull(i), c, showKeys, Modifier.weight(if (i == 2) 1.4f else 1f)) { onGrade(i + 1) }
        }
    }
}

@Composable
private fun GradeButton(grade: Int, label: String, interval: String?, c: InzaColors, showKey: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    val good = grade == 3
    val (fill, fillEdge, on) = when (grade) {
        1 -> Triple(c.again, c.againPress, Color.White)
        2 -> Triple(c.hard, c.hardPress, Color(0xFF1C1B19))
        3 -> Triple(c.goodPress, c.goodPress, Color.White)
        else -> Triple(c.easy, c.easyPress, Color.White)
    }
    val tone = when (grade) {
        1 -> c.againInk
        2 -> c.hardInk
        3 -> c.onGood
        else -> c.easyInk
    }
    val face = when {
        pressed -> fill
        good -> c.good
        else -> c.surface
    }
    val edge = when {
        pressed -> fillEdge
        good -> c.good
        else -> c.lineStrong
    }
    val labelColor = if (pressed) on else tone
    val subColor = if (pressed || good) on else c.ink2
    Box(
        modifier
            .then(if (!pressed) Modifier.shadow(0.5.dp, shape, clip = false) else Modifier)
            .height(56.dp)
            .clip(shape)
            .background(face)
            .border(1.dp, edge, shape)
            .clickable(interaction, indication = null, role = Role.Button, onClickLabel = label, onClick = onClick)
            .semantics { stateDescription = interval ?: "" },
        contentAlignment = Alignment.Center,
    ) {
        if (showKey) {
            T(
                grade.toString(),
                TextStyle(fontFamily = InzaFonts.mono, fontSize = 11.sp, lineHeight = 11.sp),
                subColor.copy(alpha = 0.6f),
                Modifier.align(Alignment.TopStart).offset(8.dp, 5.dp),
            )
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(label, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 20.sp), labelColor, maxLines = 1)
            if (interval != null) {
                T(interval, TextStyle(fontFamily = InzaFonts.mono, fontSize = 12.sp, lineHeight = 16.sp), subColor, maxLines = 1)
            }
        }
    }
}

enum class BadgeKind { Neutral, New, Learn, Review, Warn, Suspended }

/** `.badge`. */
@Composable
fun Badge(text: String, kind: BadgeKind = BadgeKind.Neutral, modifier: Modifier = Modifier) {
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
    Box(
        modifier
            .height(24.dp)
            .background(bg, shape)
            .then(if (kind == BadgeKind.Suspended) Modifier.border(1.dp, c.lineStrong, shape) else Modifier)
            .padding(horizontal = 9.dp),
        contentAlignment = Alignment.Center,
    ) {
        T(text, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 13.sp), fg, maxLines = 1)
    }
}

/** One row of queue counts: new, learning, due. Zero is quiet. */
@Composable
fun CountsRow(counts: DueCounts, cell: Dp = 44.dp, size: Float = 15f, current: Int = -1) {
    val c = LocalInzaColors.current
    Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        listOf(counts.new to c.easyInk, counts.learning to c.againInk, counts.review to c.goodInk).forEachIndexed { i, (n, color) ->
            val style = TextStyle(
                fontFamily = InzaFonts.ui,
                fontWeight = if (n == 0) FontWeight.Normal else FontWeight.SemiBold,
                fontSize = size.sp,
                lineHeight = (size + 9).sp,
                textAlign = TextAlign.End,
                fontFeatureSettings = "tnum",
            )
            Box(Modifier.width(cell)) {
                T(
                    "%,d".format(n),
                    style,
                    if (n == 0) c.ink3 else color,
                    Modifier
                        .align(Alignment.CenterEnd)
                        .then(if (i == current) Modifier.drawBehindLine(color) else Modifier),
                )
            }
        }
    }
}

@Composable
fun CountsHead(cell: Dp = 44.dp) {
    val c = LocalInzaColors.current
    Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for (label in listOf("New", "Lrn", "Due")) {
            T(label, Type.legend, c.ink3, Modifier.width(cell), align = TextAlign.End)
        }
    }
}

private fun Modifier.drawBehindLine(color: Color) = drawBehind {
    val h = 2.dp.toPx()
    drawRect(color, androidx.compose.ui.geometry.Offset(0f, size.height - h), androidx.compose.ui.geometry.Size(size.width, h))
}

/** `.deck-row`. */
@Composable
fun DeckRow(title: String, sub: String, counts: DueCounts?, onClick: () -> Unit, modifier: Modifier = Modifier, selected: Boolean = false) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        modifier
            .fillMaxWidth()
            .clip(shape)
            .background(if (selected) c.hover else c.surface)
            .border(1.dp, if (selected) c.lineStrong else c.line, shape)
            .clickable(role = Role.Button, onClick = onClick)
            .heightIn(min = 64.dp)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(title, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, lineHeight = 22.sp), c.ink, maxLines = 2)
            T(sub, Type.meta, c.ink3, maxLines = 1)
        }
        if (counts != null) CountsRow(counts)
    }
}

/** `.tabs`: underline tabs with counts. */
@Composable
fun Tabs(items: List<Pair<String, String?>>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    Row(
        modifier
            .fillMaxWidth()
            .drawBehindBottomLine(c.line)
            .horizontalScroll(rememberScrollState()),
    ) {
        items.forEachIndexed { i, (label, count) ->
            val on = i == selected
            Row(
                Modifier
                    .height(44.dp)
                    .semantics { role = Role.Tab; this.selected = on }
                    .clickable { onSelect(i) }
                    .then(if (on) Modifier.drawBehindLine(c.ink) else Modifier)
                    .padding(horizontal = 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                T(label, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 15.sp, lineHeight = 20.sp), if (on) c.ink else c.ink3, maxLines = 1)
                if (count != null) T(count, Type.legend.copy(fontFeatureSettings = "tnum"), if (on) c.ink else c.ink3, maxLines = 1)
            }
        }
    }
}

private fun Modifier.drawBehindBottomLine(color: Color) = drawBehind {
    val h = 1.dp.toPx()
    drawRect(color, androidx.compose.ui.geometry.Offset(0f, size.height - h), androidx.compose.ui.geometry.Size(size.width, h))
}

/** `.switch`. */
@Composable
fun Switch(checked: Boolean, onChange: (Boolean) -> Unit, label: String) {
    val c = LocalInzaColors.current
    Box(
        Modifier
            .size(width = 44.dp, height = 44.dp)
            .clickable(role = Role.Switch, onClickLabel = label) { onChange(!checked) }
            .semantics { stateDescription = if (checked) "On" else "Off" },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.size(width = 44.dp, height = 26.dp).background(if (checked) c.ink else c.heat2, CircleShape)) {
            Box(
                Modifier
                    .offset(x = if (checked) 21.dp else 3.dp, y = 3.dp)
                    .size(20.dp)
                    .shadow(1.dp, CircleShape)
                    .background(if (checked) c.bg else Color.White, CircleShape),
            )
        }
    }
}

/** `.setting`: a name, a hint, and a control. */
@Composable
fun SettingRow(name: String, hint: String?, modifier: Modifier = Modifier, control: @Composable RowScope.() -> Unit = {}) {
    val c = LocalInzaColors.current
    Row(
        modifier.fillMaxWidth().heightIn(min = 64.dp).padding(vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(name, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 16.sp, lineHeight = 22.sp), c.ink)
            if (hint != null) T(hint, Type.small, c.ink3)
        }
        control()
    }
}

/** A text field in the `.numfield` look. */
@Composable
fun Field(value: String, onChange: (String) -> Unit, placeholder: String, modifier: Modifier = Modifier, mono: Boolean = false, keyboard: KeyboardOptions = KeyboardOptions.Default) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    val style = TextStyle(fontFamily = if (mono) InzaFonts.mono else InzaFonts.ui, fontSize = 16.sp, lineHeight = 22.sp, color = c.ink)
    BasicTextField(
        value,
        onChange,
        modifier,
        singleLine = true,
        textStyle = style,
        cursorBrush = SolidColor(c.focus),
        keyboardOptions = keyboard,
        decorationBox = { inner ->
            Box(
                Modifier
                    .height(44.dp)
                    .background(c.surface, shape)
                    .border(1.dp, c.lineStrong, shape)
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (value.isEmpty()) T(placeholder, style, c.ink3, maxLines = 1)
                inner()
            }
        },
    )
}

/** A bordered group of settings or rows (`.card`-like panel without the card's height). */
@Composable
fun Panel(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r4)
    Column(
        modifier
            .fillMaxWidth()
            .background(c.surface, shape)
            .border(1.dp, c.line, shape)
            .padding(horizontal = 16.dp, vertical = 4.dp),
        content = content,
    )
}

@Composable
fun Divider() {
    Box(Modifier.fillMaxWidth().height(1.dp).background(LocalInzaColors.current.line))
}

/** The brand: a small orange dot and the name. */
@Composable
fun Brand() {
    val c = LocalInzaColors.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(10.dp).background(c.orange, CircleShape))
        Spacer(Modifier.width(8.dp))
        T("Inza", TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp), c.ink)
    }
}

/** A screen's top bar: back, title, actions. */
@Composable
fun TopBar(title: String?, onBack: (() -> Unit)?, modifier: Modifier = Modifier, backLabel: String = "Back", actions: @Composable RowScope.() -> Unit = {}) {
    val c = LocalInzaColors.current
    Row(
        modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        when {
            onBack != null -> Btn("‹  $backLabel", onBack, kind = BtnKind.Ghost, size = BtnSize.Sm)
            title == null -> Box(Modifier.padding(start = 8.dp)) { Brand() }
        }
        Box(Modifier.weight(1f).padding(horizontal = 8.dp)) {
            if (title != null) T(title, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, lineHeight = 22.sp), c.ink, maxLines = 1)
        }
        actions()
    }
}

/** A centered column with the phone gutter, at most [max] wide (tablets). */
@Composable
fun Centered(modifier: Modifier = Modifier, max: Dp = 760.dp, content: @Composable ColumnScope.() -> Unit) {
    Box(modifier.fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.widthIn(max = max).fillMaxWidth().padding(horizontal = 16.dp), content = content)
    }
}
