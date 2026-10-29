package dev.inza.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

/** `.switch`, with a 44 dp hit area. */
@Composable
fun Switch(checked: Boolean, onChange: (Boolean) -> Unit, label: String, enabled: Boolean = true) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Box(
        Modifier
            .size(width = 52.dp, height = 44.dp)
            .clickable(interaction, indication = null, enabled = enabled, role = Role.Switch) { onChange(!checked) }
            .semantics {
                contentDescription = label
                stateDescription = if (checked) "On" else "Off"
            },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier
                .focusRing(focused, c.focus, 13.dp)
                .size(width = 44.dp, height = 26.dp)
                .background(if (!enabled) c.line else if (checked) c.ink else c.heat2, CircleShape),
        ) {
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

/**
 * A choice of a few values side by side: a sunk track with the chosen
 * segment raised on the surface. For settings with two to four values.
 */
@Composable
fun <T> Segmented(options: List<Pair<T, String>>, selected: T, onSelect: (T) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    val track = RoundedCornerShape(InzaTokens.r3)
    val segment = RoundedCornerShape(InzaTokens.r2)
    Row(modifier.heightIn(min = 44.dp).background(c.sunk, track).padding(3.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for ((value, label) in options) {
            val on = value == selected
            Box(
                Modifier
                    .heightIn(min = 38.dp)
                    .then(if (on) Modifier.shadow(0.5.dp, segment, clip = false).background(c.surface, segment).border(1.dp, c.line, segment) else Modifier)
                    .selectable(on, role = Role.RadioButton) { onSelect(value) }
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                T(label, Type.legend.copy(fontSize = 14.sp, lineHeight = 20.sp), if (on) c.ink else c.ink3, maxLines = 1)
            }
        }
    }
}

/** The `.numfield` frame for text inputs: surface, hairline, focus ring. */
@Composable
private fun FieldFrame(focused: Boolean, modifier: Modifier = Modifier, minHeight: Dp = 44.dp, content: @Composable () -> Unit) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Box(
        modifier
            .focusRing(focused, c.focus, InzaTokens.r3)
            .heightIn(min = minHeight)
            .background(c.surface, shape)
            .border(1.dp, c.lineStrong, shape)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        contentAlignment = Alignment.CenterStart,
    ) { content() }
}

/** A one-line text input. */
@Composable
fun Field(
    value: String,
    onChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    mono: Boolean = false,
    keyboardType: KeyboardType = KeyboardType.Text,
    imeAction: ImeAction = ImeAction.Done,
    onDone: (() -> Unit)? = null,
) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val style = TextStyle(fontFamily = if (mono) InzaFonts.mono else InzaFonts.ui, fontSize = if (mono) 15.sp else 16.sp, lineHeight = 22.sp, color = c.ink)
    BasicTextField(
        value,
        onChange,
        modifier.semantics { contentDescription = placeholder },
        singleLine = true,
        textStyle = style,
        cursorBrush = SolidColor(c.focus),
        interactionSource = interaction,
        keyboardOptions = KeyboardOptions(keyboardType = keyboardType, imeAction = imeAction, autoCorrectEnabled = !mono),
        keyboardActions = KeyboardActions(onDone = { onDone?.invoke() }, onSearch = { onDone?.invoke() }, onGo = { onDone?.invoke() }),
        decorationBox = { inner ->
            FieldFrame(focused) {
                if (value.isEmpty()) T(placeholder, style, c.ink3, maxLines = 1)
                inner()
            }
        },
    )
}

/** A multi-line text input, for note fields. */
@Composable
fun TextArea(value: String, onChange: (String) -> Unit, label: String, modifier: Modifier = Modifier, mono: Boolean = false) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val style = TextStyle(fontFamily = if (mono) InzaFonts.mono else InzaFonts.card, fontSize = if (mono) 14.sp else 17.sp, lineHeight = if (mono) 21.sp else 26.sp, color = c.ink)
    BasicTextField(
        value,
        onChange,
        modifier.fillMaxWidth().semantics { contentDescription = label },
        textStyle = style,
        cursorBrush = SolidColor(c.focus),
        interactionSource = interaction,
        minLines = 2,
        decorationBox = { inner -> FieldFrame(focused, minHeight = 64.dp) { inner() } },
    )
}

/**
 * `.numfield`: a whole number with its unit, such as `20 / day`. Only a
 * value in [range] reaches [onChange] (and an empty field as null when
 * [allowEmpty]); anything else stays on screen in the Again ink until it is
 * corrected, and the owner keeps the last good value.
 */
@Composable
fun NumberField(value: Int?, onChange: (Int?) -> Unit, range: IntRange, unit: String?, label: String, allowEmpty: Boolean = false) {
    val c = LocalInzaColors.current
    var text by remember(value) { mutableStateOf(value?.toString() ?: "") }
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val good = text.toIntOrNull()?.let { it in range } ?: (text.isEmpty() && allowEmpty)
    val style = TextStyle(fontFamily = InzaFonts.ui, fontSize = 17.sp, lineHeight = 24.sp, color = if (good) c.ink else c.againInk, textAlign = TextAlign.End, fontFeatureSettings = "tnum")
    Row(verticalAlignment = Alignment.CenterVertically) {
        BasicTextField(
            text,
            { t ->
                text = t.filter(Char::isDigit).take(6)
                val n = text.toIntOrNull()
                when {
                    n != null && n in range -> onChange(n)
                    text.isEmpty() && allowEmpty -> onChange(null)
                }
            },
            Modifier.width(if (unit == null) 88.dp else 128.dp).semantics { contentDescription = label },
            singleLine = true,
            textStyle = style,
            cursorBrush = SolidColor(c.focus),
            interactionSource = interaction,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
            decorationBox = { inner ->
                FieldFrame(focused) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) {
                            if (text.isEmpty() && allowEmpty) T("None", style, c.ink3, maxLines = 1)
                            inner()
                        }
                        if (unit != null) T(unit, Type.small, c.ink3, maxLines = 1)
                    }
                }
            },
        )
    }
}

/** A setting whose value is one of a list: the current value, and a dialog to choose another. */
@Composable
fun <T> Picker(options: List<Pair<T, String>>, selected: T, onSelect: (T) -> Unit, title: String) {
    val c = LocalInzaColors.current
    var open by remember { mutableStateOf(false) }
    Btn(options.firstOrNull { it.first == selected }?.second ?: "—", { open = true }, size = BtnSize.Sm)
    if (!open) return
    Dialog(onDismissRequest = { open = false }) {
        val shape = RoundedCornerShape(InzaTokens.r4)
        Column(
            Modifier
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .shadow(12.dp, shape)
                .background(c.surface, shape)
                .border(1.dp, c.line, shape)
                .padding(vertical = 12.dp)
                .verticalScroll(rememberScrollState()),
        ) {
            T(title, Type.heading, c.ink, Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
            for ((value, label) in options) {
                val on = value == selected
                Row(
                    Modifier
                        .fillMaxWidth()
                        .heightIn(min = 48.dp)
                        .selectable(on, role = Role.RadioButton) {
                            onSelect(value)
                            open = false
                        }
                        .background(if (on) c.hover else Color.Transparent)
                        .padding(horizontal = 20.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Box(
                        Modifier.size(18.dp).border(if (on) 5.dp else 1.5.dp, if (on) c.ink else c.lineStrong, CircleShape),
                    )
                    T(label, Type.body, c.ink)
                }
            }
        }
    }
}
