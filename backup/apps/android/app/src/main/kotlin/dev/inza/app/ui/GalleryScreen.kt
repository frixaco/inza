package dev.inza.app.ui

import android.content.res.AssetManager
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.Screen
import dev.inza.cardview.CardSurface
import dev.inza.cardview.CardView
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.CardViewState
import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.model.Side
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer

/** One entry of a crates/render `<name>.expected.json`. */
@Serializable
data class RenderedSide(val variant: String, val side: Side, val card: Card)

/** A fixture note and every card side it renders to. */
data class Fixture(val name: String, val sides: List<RenderedSide>)

fun parseFixture(name: String, json: String): Fixture =
    Fixture(name, CardJson.decodeFromString(ListSerializer(RenderedSide.serializer()), json))

/** Loads the fixtures the Gradle task copied into `assets/fixtures`. */
fun loadAssetFixtures(assets: AssetManager): List<Fixture> =
    assets.list("fixtures").orEmpty().filter { it.endsWith(".json") }.sorted().map { file ->
        parseFixture(file.removeSuffix(".json"), assets.open("fixtures/$file").bufferedReader().use { it.readText() })
    }

/**
 * What the gallery shows as the learner's typed text on a back: the expected
 * answer with one character dropped (a typical slip), so the diff is visible.
 * Odd slots are typed correctly, so both result states show.
 */
fun demoTyped(card: Card): Map<Int, String> = card.typed.mapNotNull { slot ->
    val expected = slot.expected ?: return@mapNotNull null
    val cps = expected.codePoints().toArray()
    val text = if (slot.slot % 2 == 1 || cps.size < 2) expected else {
        val drop = cps.size / 2
        cps.filterIndexed { k, _ -> k != drop }.joinToString("") { String(Character.toChars(it)) }
    }
    slot.slot to text
}.toMap()

/** One rendered side in the design system's card, with a caption. */
@Composable
fun FixtureCard(side: RenderedSide, hooks: CardViewHooks, modifier: Modifier = Modifier) {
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
fun FixtureGallery(fixtures: List<Fixture>, hooks: CardViewHooks, modifier: Modifier = Modifier) {
    val colors = LocalInzaColors.current
    BoxWithConstraints(modifier.fillMaxSize().background(colors.bg).testTag("gallery")) {
        val wide = maxWidth >= 720.dp
        LazyColumn(Modifier.fillMaxSize(), horizontalAlignment = Alignment.CenterHorizontally) {
            items(fixtures, key = { it.name }) { fixture ->
                Column(
                    Modifier.widthIn(max = 1200.dp).fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    BasicText(
                        fixture.name,
                        style = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = InzaTokens.textHeading, lineHeight = 26.sp, color = colors.ink),
                    )
                    for ((_, sides) in fixture.sides.groupBy { it.variant }) {
                        if (wide) {
                            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                                for (side in sides) FixtureCard(side, hooks, Modifier.weight(1f))
                            }
                        } else {
                            for (side in sides) FixtureCard(side, hooks, Modifier.fillMaxWidth())
                        }
                    }
                    Spacer(Modifier.height(8.dp))
                }
            }
        }
    }
}

/** The debug build's gallery of every fixture card, with its own light and dark switch. */
@Composable
fun GalleryScreen(ctx: ScreenContext, dark: Boolean) {
    val assets = LocalContext.current.assets
    val fixtures = remember { loadAssetFixtures(assets) }
    var galleryDark by remember(dark) { mutableStateOf(dark) }
    Screen("Card fixtures · ${fixtures.size}", ctx.nav::pop, "fixtures", actions = {
        Btn(if (galleryDark) "Light" else "Dark", { galleryDark = !galleryDark }, kind = BtnKind.Ghost, size = BtnSize.Sm)
    }) {
        InzaTheme(galleryDark) { FixtureGallery(fixtures, ctx.graph.previewHooks) }
    }
}
