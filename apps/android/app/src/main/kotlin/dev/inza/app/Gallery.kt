package dev.inza.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.Side
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

/** One rendered side in the design system's card, with a caption. */
@Composable
fun FixtureCard(fixture: String, side: RenderedSide, hooks: CardViewHooks, modifier: Modifier = Modifier) {
    val colors = LocalInzaColors.current
    val state = remember(side) {
        CardViewState(typed = if (side.side == Side.Back) demoTyped(side.card) else emptyMap())
    }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        val variant = side.variant.ifEmpty { "forward" }
        BasicText(
            "$variant · ${side.side.name.lowercase()}",
            style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = InzaTokens.textLabel, lineHeight = 18.sp, color = colors.ink3),
        )
        CardSurface(Modifier.fillMaxWidth(), minHeight = 200.dp) {
            CardView(side.card, Modifier.fillMaxWidth(), state = state, hooks = hooks)
        }
    }
}

/**
 * Every fixture card, front and back, side by side when there is room
 * (tablets). The app passes the core's math and typed comparison in [hooks].
 */
@Composable
fun FixtureGallery(fixtures: List<Fixture>, dark: Boolean, onToggleTheme: () -> Unit, hooks: CardViewHooks) {
    InzaTheme(dark) {
        val colors = LocalInzaColors.current
        val insets = WindowInsets.safeDrawing.asPaddingValues()
        BoxWithConstraints(Modifier.fillMaxSize().background(colors.bg).testTag("gallery")) {
            val wide = maxWidth >= 720.dp
            LazyColumn(
                contentPadding = insets,
                modifier = Modifier.fillMaxSize(),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                item {
                    Row(
                        Modifier.widthIn(max = 1200.dp).fillMaxWidth().padding(16.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.size(10.dp).background(colors.orange, CircleShape))
                        Spacer(Modifier.size(8.dp))
                        BasicText("Inza", style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, color = colors.ink))
                        Spacer(Modifier.size(12.dp))
                        BasicText(
                            "Card fixtures · ${fixtures.size}",
                            Modifier.weight(1f),
                            style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = InzaTokens.textLabel, color = colors.ink3),
                        )
                        val shape = RoundedCornerShape(InzaTokens.r3)
                        BasicText(
                            if (dark) "Light theme" else "Dark theme",
                            Modifier
                                .clickable(role = Role.Button, onClick = onToggleTheme)
                                .border(1.dp, colors.lineStrong, shape)
                                .background(colors.surface, shape)
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                            style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 14.sp, color = colors.ink),
                        )
                    }
                }
                items(fixtures, key = { it.name }) { fixture ->
                    Column(
                        Modifier.widthIn(max = 1200.dp).fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        BasicText(
                            fixture.name,
                            style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = InzaTokens.textHeading, lineHeight = 26.sp, color = colors.ink),
                        )
                        for ((variant, sides) in fixture.sides.groupBy { it.variant }) {
                            if (wide) {
                                Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                                    for (side in sides) FixtureCard(fixture.name, side, hooks, Modifier.weight(1f))
                                }
                            } else {
                                for (side in sides) FixtureCard(fixture.name, side, hooks, Modifier.fillMaxWidth())
                            }
                        }
                        Spacer(Modifier.height(8.dp))
                    }
                }
            }
        }
    }
}
