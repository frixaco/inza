package dev.inza.cardview

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Stable
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.inza.cardview.model.Card
import dev.inza.cardview.model.MediaSlot
import dev.inza.cardview.model.TypedComparison
import dev.inza.cardview.theme.InzaColors
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

/**
 * Compares a typed answer with the expected one. The core's `compare_typed`
 * (crates/render/src/typed.rs) implements it; the app passes it in through FFI.
 */
fun interface TypedComparer {
    fun compare(typed: String, expected: String): TypedComparison
}

/** What the platform supplies to the painter: media, math layout, playback, typed comparison. */
@Stable
class CardViewHooks(
    val media: MediaRenderer = PlaceholderMediaRenderer,
    val math: MathPainter = PlaceholderMathPainter,
    val onPlay: (MediaSlot) -> Unit = {},
    val comparer: TypedComparer? = null,
)

/** Learner state of one shown card: typed text per slot, open hints. */
@Stable
class CardViewState(typed: Map<Int, String> = emptyMap()) {
    val typed = mutableStateMapOf<Int, String>().apply { putAll(typed) }
    private val openSections = mutableStateMapOf<String, Boolean>()

    fun isOpen(key: String): Boolean = openSections[key] ?: false
    fun toggle(key: String) {
        openSections[key] = !isOpen(key)
    }
}

@Composable
fun rememberCardViewState(card: Card): CardViewState = remember(card) { CardViewState() }

/** Everything the painter's pieces read while drawing one card. */
internal class PaintEnv(
    val colors: InzaColors,
    val measurer: TextMeasurer,
    val density: Density,
    val hooks: CardViewHooks,
    val state: CardViewState,
    val card: Card,
) {
    /** Table cells this face may still draw ([MAX_TABLE_CELLS]). */
    var tableCellsLeft = MAX_TABLE_CELLS
}

/**
 * The most table cells one card face draws. A note of 450 KB holds 90 000
 * cells, each laid out and measured in the table's grid; cells past this
 * are left out with a line that says how many (as on desktop and iOS).
 */
const val MAX_TABLE_CELLS = 2000

internal val LocalPaintEnv = staticCompositionLocalOf<PaintEnv> { error("No card is being painted") }

/**
 * Draws one side of one card tree: front, note media, answer, personal
 * (DECK_DESIGN §8). Wrap it in [CardSurface] for the design system's card.
 */
@Composable
fun CardView(
    card: Card,
    modifier: Modifier = Modifier,
    state: CardViewState = rememberCardViewState(card),
    hooks: CardViewHooks = remember { CardViewHooks() },
) {
    val colors = LocalInzaColors.current
    val measurer = rememberTextMeasurer()
    val density = LocalDensity.current
    val env = remember(colors, measurer, density, hooks, state, card) {
        PaintEnv(colors, measurer, density, hooks, state, card)
    }
    CompositionLocalProvider(LocalPaintEnv provides env) {
        Column(
            modifier = modifier,
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            for (section in card.front) SectionView(section, Area.Front)
            if (card.noteMedia.isNotEmpty()) MediaRow(card.noteMedia)
            if (card.answer.isNotEmpty() || card.personal.isNotEmpty()) {
                Box(Modifier.fillMaxWidth().height(1.dp).background(colors.line))
            }
            for (section in card.answer) SectionView(section, Area.Answer)
            if (card.personal.isNotEmpty()) PersonalView(card.personal)
        }
    }
}

/** The design system's card (components.css `.card`) around a [CardView]. */
@Composable
fun CardSurface(
    modifier: Modifier = Modifier,
    minHeight: Dp = 360.dp,
    contentAlignment: Alignment = Alignment.Center,
    content: @Composable () -> Unit,
) {
    val colors = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r4)
    Box(
        modifier = modifier
            .shadow(if (colors.dark) 1.dp else 0.5.dp, shape, clip = false)
            .background(colors.surface, shape)
            .border(1.dp, colors.line, shape)
            .heightIn(min = minHeight)
            .padding(start = 24.dp, end = 24.dp, top = 24.dp, bottom = 40.dp),
        contentAlignment = contentAlignment,
    ) {
        content()
    }
}
