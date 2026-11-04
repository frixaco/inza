package dev.inza.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.FlowRowScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.core.Grade
import dev.inza.cardview.theme.InzaColors
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.delay

enum class BtnKind { Default, Solid, Ghost, Danger }

enum class BtnSize(val height: Dp, val padding: Dp, val fontSize: Int) {
    Sm(InzaTokens.hSm, 12.dp, 14),
    Md(InzaTokens.hMd, 16.dp, 15),
    Lg(52.dp, 20.dp, 16),
    Xl(60.dp, 24.dp, 17),
}

/** The tap area is at least [InzaTokens.hMd] tall; a smaller face is centered in it (`.btn--sm::after`). */
private fun Modifier.hitArea(size: BtnSize, onClick: Modifier): Modifier =
    then(onClick).heightIn(min = InzaTokens.hMd).padding(vertical = ((InzaTokens.hMd - size.height) / 2).coerceAtLeast(0.dp))

/** The 2 px focus ring, 2 px outside the control (`:focus-visible`). Shown for keyboard focus only. */
fun Modifier.focusRing(focused: Boolean, color: Color, radius: Dp): Modifier = drawWithContent {
    drawContent()
    if (focused) {
        val gap = 2.dp.toPx()
        val w = 2.dp.toPx()
        val inset = -(gap + w / 2)
        drawRoundRect(
            color = color,
            topLeft = Offset(inset, inset),
            size = Size(size.width - 2 * inset, size.height - 2 * inset),
            cornerRadius = CornerRadius(radius.toPx() + gap + w / 2),
            style = Stroke(w),
        )
    }
}

/**
 * `.btn`. One [BtnKind.Solid] per screen. [shortcut] shows a key hint
 * beside the label when a hardware keyboard is present.
 */
@Composable
fun Btn(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    kind: BtnKind = BtnKind.Default,
    size: BtnSize = BtnSize.Md,
    enabled: Boolean = true,
    shortcut: String? = null,
) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    val solid = kind == BtnKind.Solid
    val face = when {
        !enabled -> if (kind == BtnKind.Ghost) Color.Transparent else c.sunk
        solid && pressed -> c.ink.copy(alpha = 0.76f).compositeOver(c.bg)
        solid -> c.ink
        pressed -> c.sunk
        kind == BtnKind.Ghost -> Color.Transparent
        else -> c.surface
    }
    val edge = when {
        kind == BtnKind.Ghost -> Color.Transparent
        !enabled -> c.line
        solid -> c.ink
        else -> c.lineStrong
    }
    val legend = when {
        !enabled -> c.ink3
        solid -> c.bg
        kind == BtnKind.Ghost -> c.ink2
        kind == BtnKind.Danger -> c.againInk
        else -> c.ink
    }
    val raised = kind != BtnKind.Ghost && enabled && !pressed
    Row(
        modifier
            .hitArea(size, Modifier.clickable(interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick))
            .focusRing(focused, c.focus, InzaTokens.r3)
            .then(if (raised) Modifier.shadow(0.5.dp, shape, clip = false) else Modifier)
            .height(size.height)
            .clip(shape)
            .background(face)
            .border(1.dp, edge, shape)
            .padding(horizontal = size.padding),
        horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val weight = if (solid) FontWeight.SemiBold else FontWeight.Medium
        T(text, TextStyle(fontFamily = InzaFonts.ui, fontWeight = weight, fontSize = size.fontSize.sp, lineHeight = 20.sp), legend, maxLines = 1)
        if (shortcut != null && LocalHardwareKeyboard.current) Kbd(shortcut, onSolid = solid)
    }
}

/**
 * A destructive action in two taps (`.btn--danger` → `.is-confirm`): the
 * first arms it and shows [confirm]; the second, within a few seconds, runs it.
 */
@Composable
fun DangerBtn(text: String, confirm: String, onConfirm: () -> Unit, modifier: Modifier = Modifier, size: BtnSize = BtnSize.Md) {
    val c = LocalInzaColors.current
    var armed by remember { mutableStateOf(false) }
    LaunchedEffect(armed) {
        if (armed) {
            delay(4_000)
            armed = false
        }
    }
    if (!armed) {
        Btn(text, { armed = true }, modifier, kind = BtnKind.Danger, size = size)
        return
    }
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        modifier
            .hitArea(
                size,
                Modifier.clickable(role = Role.Button) {
                    armed = false
                    onConfirm()
                },
            )
            .height(size.height)
            .clip(shape)
            .background(c.again)
            .padding(horizontal = size.padding),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        T(confirm, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = size.fontSize.sp, lineHeight = 20.sp), Color.White, maxLines = 1)
    }
}

/** `.kbd`: a key hint. */
@Composable
private fun Kbd(key: String, onSolid: Boolean = false) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r1)
    Box(
        Modifier
            .heightIn(min = 22.dp)
            .widthIn(min = 22.dp)
            .then(if (onSolid) Modifier.border(1.dp, c.bg.copy(alpha = 0.45f), shape) else Modifier.background(c.surface, shape).border(1.dp, c.lineStrong, shape))
            .padding(horizontal = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        T(key, TextStyle(fontFamily = InzaFonts.mono, fontSize = 12.sp, lineHeight = 12.sp), if (onSolid) c.bg.copy(alpha = 0.8f) else c.ink3, maxLines = 1)
    }
}

/** The four grades, Good primary and wider (`.grades`); the [pressed] grade, being saved, stays filled. */
@Composable
fun GradeBar(intervals: Map<Grade, String>, onGrade: (Grade) -> Unit, modifier: Modifier = Modifier, pressed: Grade? = null) {
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        for (grade in Grade.entries) {
            GradeButton(grade, intervals[grade], grade == pressed, Modifier.weight(if (grade == Grade.Good) 1.4f else 1f)) { onGrade(grade) }
        }
    }
}

private data class GradeTones(val fill: Color, val fillEdge: Color, val on: Color, val tone: Color)

private fun tones(grade: Grade, c: InzaColors) = when (grade) {
    Grade.Again -> GradeTones(c.again, c.againPress, Color.White, c.againInk)
    Grade.Hard -> GradeTones(c.hard, c.hardPress, Color(0xFF1C1B19), c.hardInk)
    Grade.Good -> GradeTones(c.goodPress, c.goodPress, Color.White, Color.White)
    Grade.Easy -> GradeTones(c.easy, c.easyPress, Color.White, c.easyInk)
}

@Composable
private fun GradeButton(grade: Grade, interval: String?, saving: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val pressed = interaction.collectIsPressedAsState().value || saving
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    val good = grade == Grade.Good
    val t = tones(grade, c)
    val face = when {
        pressed -> t.fill
        good -> c.good
        else -> c.surface
    }
    val edge = when {
        pressed -> t.fillEdge
        good -> c.good
        else -> c.lineStrong
    }
    val label = if (pressed) t.on else t.tone
    val sub = if (pressed || good) t.on else c.ink2
    Box(
        modifier
            .focusRing(focused, c.focus, InzaTokens.r3)
            .then(if (!pressed) Modifier.shadow(0.5.dp, shape, clip = false) else Modifier)
            .heightIn(min = 56.dp)
            .clip(shape)
            .background(face)
            .border(1.dp, edge, shape)
            .clickable(interaction, indication = null, role = Role.Button, onClick = onClick)
            .semantics {
                contentDescription = listOfNotNull(grade.label, interval).joinToString(", ")
                if (saving) stateDescription = "Saving"
            },
        contentAlignment = Alignment.Center,
    ) {
        if (LocalHardwareKeyboard.current) {
            T(
                grade.number.toString(),
                TextStyle(fontFamily = InzaFonts.mono, fontSize = 11.sp, lineHeight = 11.sp),
                sub.copy(alpha = 0.6f),
                Modifier.align(Alignment.TopStart).offset(8.dp, 5.dp),
            )
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(grade.label, TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 20.sp), label, maxLines = 1)
            if (interval != null) T(interval, TextStyle(fontFamily = InzaFonts.mono, fontSize = 12.sp, lineHeight = 16.sp), sub, maxLines = 1)
        }
    }
}

/** A row of buttons that wraps on narrow screens. */
@Composable
fun ButtonRow(modifier: Modifier = Modifier, content: @Composable FlowRowScope.() -> Unit) {
    FlowRow(
        modifier.padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}
