package dev.inza.cardview

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.model.Block
import dev.inza.cardview.model.Field
import dev.inza.cardview.model.Inline
import dev.inza.cardview.model.MediaKind
import dev.inza.cardview.model.MediaPlacement
import dev.inza.cardview.model.PartNode
import dev.inza.cardview.model.Section
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens

/** The two areas of a card. The front stays visible above the answer on the back. */
internal enum class Area { Front, Answer }

@Composable
internal fun SectionView(section: Section, area: Area) {
    when (section) {
        is Section.Content -> if (section.collapsed) {
            CollapsibleSection(section)
        } else {
            ContentSection(section, area)
        }
        is Section.Occlusion -> OcclusionView(section.occlusion)
        is Section.TypedInput -> TypedInputField(section.slot)
        is Section.TypedResults -> TypedResultsView(section.slots)
    }
}

@Composable
private fun ContentSection(section: Section.Content, area: Area) {
    val env = LocalPaintEnv.current
    val style = contentStyle(env, area, section)
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        for (part in section.parts) PartView(part, style)
    }
}

/** The text style of a content field, from tokens.css (card word, sentence, answer). */
private fun contentStyle(env: PaintEnv, area: Area, section: Section.Content): TextStyle {
    val colors = env.colors
    val base = TextStyle(
        fontFamily = InzaFonts.card,
        color = colors.ink,
        localeList = env.card.lang?.let { LocaleList(it) },
    )
    return when {
        section.field == Field.Extra || section.field == Field.Hint ->
            base.copy(fontSize = InzaTokens.textBody, lineHeight = 24.sp, color = colors.ink2)
        area == Area.Front && isWord(section) ->
            base.copy(fontSize = InzaTokens.textCardWord, lineHeight = 83.sp, fontWeight = FontWeight.Medium)
        area == Area.Front ->
            base.copy(fontSize = InzaTokens.textCardSentence, lineHeight = 38.sp)
        else ->
            base.copy(fontSize = InzaTokens.textCardAnswer, lineHeight = 30.sp, fontWeight = FontWeight.Medium)
    }
}

/** A single short word on the front, such as 私 or perro: drawn at the card word size. */
private fun isWord(section: Section.Content): Boolean {
    val part = section.parts.singleOrNull() ?: return false
    val block = part.blocks.singleOrNull() as? Block.Paragraph ?: return false
    if (block.inlines.any { it !is Inline.Text && it !is Inline.Ruby }) return false
    val text = buildString {
        for (inline in block.inlines) when (inline) {
            is Inline.Text -> append(inline.text)
            is Inline.Ruby -> inline.base.filterIsInstance<Inline.Text>().forEach { append(it.text) }
            else -> {}
        }
    }.trim()
    return text.isNotEmpty() &&
        text.codePointCount(0, text.length) <= 6 &&
        text.none { it.isWhitespace() || it in SENTENCE_MARKS }
}

private const val SENTENCE_MARKS = "。、．，！？.,!?;:"

@Composable
internal fun PartView(part: PartNode, areaStyle: TextStyle) {
    val style = part.lang?.let { areaStyle.copy(localeList = LocaleList(it)) } ?: areaStyle
    val centered = isCentered(part.blocks)
    val beside = part.media.filter { it.placement == MediaPlacement.BesideText }
    val below = part.media.filter { it.placement != MediaPlacement.BesideText }
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = if (centered) Alignment.CenterHorizontally else Alignment.Start,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        part.label?.let { PartLabel(it) }
        if (part.blocks.isNotEmpty()) {
            val blocks = @Composable { mod: Modifier ->
                BlocksView(part.blocks, BlockCtx(style, centered), mod)
            }
            if (beside.isEmpty()) {
                blocks(Modifier)
            } else {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    blocks(Modifier.weight(1f, fill = false))
                    for (slot in beside) AudioButton(slot)
                }
            }
        }
        // Linked images and videos below the text; a media-only part's media in place.
        for (slot in below) {
            if (slot.kind == MediaKind.Audio) AudioButton(slot) else MediaView(slot)
        }
    }
}

/** Short inline content is centered like the design system's card face; structured content starts at the edge. */
private fun isCentered(blocks: List<Block>): Boolean = blocks.all {
    it is Block.Paragraph || it is Block.Heading || it is Block.Math || it is Block.Table || it == Block.Rule
}

@Composable
internal fun PartLabel(label: String) {
    val env = LocalPaintEnv.current
    BasicText(
        text = label,
        style = TextStyle(
            fontFamily = InzaFonts.ui,
            fontWeight = FontWeight.Medium,
            fontSize = InzaTokens.textLabel,
            lineHeight = 18.sp,
            color = env.colors.ink3,
        ),
    )
}

/** The hint: a ghost button that opens its content. */
@Composable
private fun CollapsibleSection(section: Section.Content) {
    val env = LocalPaintEnv.current
    val key = section.parts.firstOrNull()?.key ?: section.field.name
    val open = env.state.isOpen(key)
    val style = contentStyle(env, Area.Front, section)
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val label = if (section.field == Field.Hint) "Hint" else "More"
        BasicText(
            text = (if (open) "▾  " else "▸  ") + label,
            style = TextStyle(
                fontFamily = InzaFonts.ui,
                fontWeight = FontWeight.Medium,
                fontSize = 14.sp,
                lineHeight = 20.sp,
                color = env.colors.ink2,
                textAlign = TextAlign.Center,
            ),
            modifier = Modifier
                .clip(RoundedCornerShape(InzaTokens.r3))
                .clickable(role = Role.Button, onClickLabel = if (open) "Hide $label" else "Show $label") {
                    env.state.toggle(key)
                }
                .heightIn(min = InzaTokens.hSm)
                .padding(horizontal = 12.dp, vertical = 8.dp),
        )
        if (open) {
            for (part in section.parts) PartView(part, style)
        }
    }
}

@Composable
internal fun PersonalView(parts: List<PartNode>) {
    val env = LocalPaintEnv.current
    val style = TextStyle(
        fontFamily = InzaFonts.card,
        color = env.colors.ink2,
        fontSize = InzaTokens.textBody,
        lineHeight = 24.sp,
        localeList = env.card.lang?.let { LocaleList(it) },
    )
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        PartLabel("Personal")
        for (part in parts) PartView(part, style)
    }
}
