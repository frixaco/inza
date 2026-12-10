package dev.inza.cardview

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.model.DiffKind
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens

/** A whole-field typed answer (components.css `.numfield` look: surface, hairline, focus ring). */
@Composable
internal fun TypedInputField(slot: Int) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    val style = TextStyle(
        fontFamily = InzaFonts.card,
        fontSize = 18.sp,
        lineHeight = 24.sp,
        color = colors.ink,
        textAlign = TextAlign.Center,
    )
    BasicTextField(
        value = env.state.typed[slot].orEmpty(),
        onValueChange = { env.state.typed[slot] = it },
        singleLine = true,
        textStyle = style,
        cursorBrush = SolidColor(colors.focus),
        interactionSource = interaction,
        modifier = Modifier
            .widthIn(max = 420.dp)
            .fillMaxWidth()
            .semantics { contentDescription = "Type the answer" },
        decorationBox = { field ->
            Box(
                Modifier
                    .then(if (focused) Modifier.border(2.dp, colors.focus, RoundedCornerShape(InzaTokens.r3 + 3.dp)).padding(3.dp) else Modifier.padding(3.dp))
                    .height(InzaTokens.hMd + 6.dp)
                    .background(colors.surface, shape)
                    .border(1.dp, colors.lineStrong, shape)
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                if (env.state.typed[slot].isNullOrEmpty()) {
                    BasicText("Type the answer", style = style.copy(color = colors.ink3))
                }
                field()
            }
        },
    )
}

/** A typed-answer input inside text, in place of a hidden cloze answer. */
@Composable
internal fun InlineTypedField(slot: Int, placeholder: String?, style: TextStyle) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val shape = RoundedCornerShape(6.dp)
    val fieldStyle = style.copy(color = colors.ink, textAlign = TextAlign.Center, lineHeight = TextUnit.Unspecified)
    BasicTextField(
        value = env.state.typed[slot].orEmpty(),
        onValueChange = { env.state.typed[slot] = it },
        singleLine = true,
        textStyle = fieldStyle,
        cursorBrush = SolidColor(colors.focus),
        modifier = Modifier.fillMaxSize().semantics { contentDescription = placeholder ?: "Type the hidden answer" },
        decorationBox = { field ->
            Box(
                Modifier
                    .fillMaxSize()
                    .background(colors.surface, shape)
                    .border(1.dp, colors.lineStrong, shape)
                    .padding(horizontal = 6.dp),
                contentAlignment = Alignment.Center,
            ) {
                if (placeholder != null && env.state.typed[slot].isNullOrEmpty()) {
                    BasicText(placeholder, style = fieldStyle.copy(color = colors.ink3), maxLines = 1)
                }
                field()
            }
        },
    )
}

/**
 * After the reveal: each slot's typed text against the expected answer.
 * Same text in ink; typed but wrong in the Again ink, struck; missing in the
 * Good ink, underlined.
 */
@Composable
internal fun TypedResultsView(slots: List<Int>) {
    val env = LocalPaintEnv.current
    val colors = env.colors
    val style = TextStyle(
        fontFamily = InzaFonts.card,
        fontSize = 20.sp,
        lineHeight = 28.sp,
        color = colors.ink,
        textAlign = TextAlign.Center,
    )
    Column(
        Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        for (slot in slots) {
            val typedSlot = env.card.typed.firstOrNull { it.slot == slot } ?: continue
            val expected = typedSlot.expected ?: continue
            val typed = env.state.typed[slot].orEmpty()
            val comparison = env.hooks.comparer?.takeIf { typed.isNotBlank() }?.compare(typed, expected)
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                val title = buildString {
                    append(
                        when {
                            comparison == null -> "Not typed"
                            comparison.correct -> "Typed · correct"
                            else -> "Typed"
                        },
                    )
                    typedSlot.cloze?.let { append(" · $it") }
                }
                PartLabel(title)
                if (comparison == null) {
                    BasicText(expected, style = style)
                } else if (comparison.correct) {
                    BasicText(comparison.typed, style = style.copy(color = colors.goodInk))
                } else {
                    val rich = InlineBuilder(env, style).apply {
                        for (segment in comparison.segments) {
                            when (segment.kind) {
                                DiffKind.Same -> plain(segment.text)
                                DiffKind.Extra -> plain(
                                    segment.text,
                                    SpanStyle(color = colors.againInk, textDecoration = TextDecoration.LineThrough),
                                    colors.again.copy(alpha = 0.14f),
                                )
                                DiffKind.Missing -> plain(
                                    segment.text,
                                    SpanStyle(color = colors.goodInk, fontWeight = FontWeight.Bold, textDecoration = TextDecoration.Underline),
                                    colors.good.copy(alpha = 0.14f),
                                )
                            }
                        }
                    }.build()
                    RichTextView(rich, style)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        PartLabel("Answer")
                        BasicText(comparison.expected, style = style.copy(fontSize = 18.sp, color = colors.ink2))
                    }
                }
            }
        }
    }
}
