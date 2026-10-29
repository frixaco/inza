package dev.inza.cardview.theme

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.inza.cardview.R
import dev.inza.cardview.model.ColorName
import dev.inza.cardview.model.HighlightKind

/** The design system's color roles (design-system/tokens.css) in one scheme. */
@Immutable
data class InzaColors(
    val dark: Boolean,
    val bg: Color,
    val surface: Color,
    val sunk: Color,
    val hover: Color,
    val line: Color,
    val lineStrong: Color,
    val ink: Color,
    val ink2: Color,
    val ink3: Color,
    val orange: Color,
    val orangeInk: Color,
    val focus: Color,
    val again: Color,
    val hard: Color,
    val good: Color,
    val easy: Color,
    val againPress: Color,
    val hardPress: Color,
    val goodPress: Color,
    val easyPress: Color,
    val againInk: Color,
    val hardInk: Color,
    val goodInk: Color,
    val easyInk: Color,
    val onGood: Color,
    val heat2: Color,
    val scrim: Color,
) {
    companion object {
        val Light = InzaColors(
            dark = false,
            bg = Color(0xFFEFEEEA),
            surface = Color(0xFFFBFAF8),
            sunk = Color(0xFFE7E5E0),
            hover = Color(0xFFE9E7E2),
            line = Color(0xFFDEDBD5),
            lineStrong = Color(0xFFCDC9C1),
            ink = Color(0xFF1C1B19),
            ink2 = Color(0xFF45433E),
            ink3 = Color(0xFF5F5C56),
            orange = Color(0xFFFF5A00),
            orangeInk = Color(0xFF953200),
            focus = Color(0xFFD14800),
            again = Color(0xFFC1272D),
            hard = Color(0xFFF2B630),
            good = Color(0xFF2C7A45),
            easy = Color(0xFF1D5FC4),
            againPress = Color(0xFFA01F24),
            hardPress = Color(0xFFDBA224),
            goodPress = Color(0xFF21613A),
            easyPress = Color(0xFF174FA6),
            againInk = Color(0xFFA81F24),
            hardInk = Color(0xFF7A4F00),
            goodInk = Color(0xFF1D6535),
            easyInk = Color(0xFF1A55B0),
            onGood = Color(0xFFFFFFFF),
            heat2 = Color(0xFFA19D94),
            scrim = Color(0x661C1B19),
        )

        val Dark = InzaColors(
            dark = true,
            bg = Color(0xFF171716),
            surface = Color(0xFF222120),
            sunk = Color(0xFF121211),
            hover = Color(0xFF2C2B29),
            line = Color(0xFF2F2E2C),
            lineStrong = Color(0xFF45443F),
            ink = Color(0xFFEEEBE4),
            ink2 = Color(0xFFC2BEB6),
            ink3 = Color(0xFF9A968E),
            orange = Color(0xFFFF5A00),
            orangeInk = Color(0xFFFF7A33),
            focus = Color(0xFFFF7A33),
            again = Color(0xFFC62F33),
            hard = Color(0xFFE9AD27),
            good = Color(0xFF2F7F49),
            easy = Color(0xFF2563C9),
            againPress = Color(0xFFA82529),
            hardPress = Color(0xFFCF9719),
            goodPress = Color(0xFF23663A),
            easyPress = Color(0xFF1D52AB),
            againInk = Color(0xFFFF8077),
            hardInk = Color(0xFFF2C14E),
            goodInk = Color(0xFF73D394),
            easyInk = Color(0xFF82B8FF),
            onGood = Color(0xFFFFFFFF),
            heat2 = Color(0xFF615F59),
            scrim = Color(0xA6000000),
        )
    }
}

/** Text and background shades of one content color name. */
@Immutable
data class ColorShades(val text: Color, val background: Color)

/**
 * The shades native painters use for the seven content color names. Mirrors
 * `color_shades` in crates/render/src/color.rs; keep the two in step.
 */
fun colorShades(name: ColorName, dark: Boolean): ColorShades {
    val (text, background) = if (!dark) {
        when (name) {
            ColorName.Red -> 0xB3261E to 0xF9D6D2
            ColorName.Orange -> 0xA04100 to 0xFBDCC4
            ColorName.Yellow -> 0x7A5A00 to 0xF6E7A6
            ColorName.Green -> 0x1D6535 to 0xD2ECD9
            ColorName.Blue -> 0x1A55B0 to 0xD6E3F8
            ColorName.Purple -> 0x6B3FB0 to 0xE6DCF7
            ColorName.Gray -> 0x5F5C56 to 0xE2DFD9
        }
    } else {
        when (name) {
            ColorName.Red -> 0xFF8077 to 0x5E2320
            ColorName.Orange -> 0xFF9A52 to 0x5A3214
            ColorName.Yellow -> 0xF2C14E to 0x4C3C0C
            ColorName.Green -> 0x73D394 to 0x1E4A2C
            ColorName.Blue -> 0x82B8FF to 0x1E3A66
            ColorName.Purple -> 0xC6A6FF to 0x3E2A63
            ColorName.Gray -> 0xAAA59D to 0x3D3C39
        }
    }
    return ColorShades(rgb(text), rgb(background))
}

/** The fill of a `mark` without `background-color` (`default_mark_background`). */
fun defaultMarkBackground(dark: Boolean): Color = colorShades(ColorName.Yellow, dark).background

/** The color name of a code highlight kind (`HighlightKind::color_name`). `null` is ordinary ink. */
fun highlightColorName(kind: HighlightKind): ColorName? = when (kind) {
    HighlightKind.Comment -> ColorName.Gray
    HighlightKind.Keyword -> ColorName.Purple
    HighlightKind.Operator -> null
    HighlightKind.String -> ColorName.Green
    HighlightKind.Number, HighlightKind.Constant -> ColorName.Orange
    HighlightKind.Function -> ColorName.Blue
    HighlightKind.Type -> ColorName.Yellow
    HighlightKind.Tag -> ColorName.Red
    HighlightKind.Attribute -> ColorName.Orange
}

/** The text color of a code highlight kind (`highlight_color`). */
fun highlightColor(kind: HighlightKind, dark: Boolean): Color? =
    highlightColorName(kind)?.let { colorShades(it, dark).text }

private fun rgb(value: Int): Color = Color(0xFF000000.toInt() or value)

/** The three type families of tokens.css. */
@OptIn(ExperimentalTextApi::class)
object InzaFonts {
    /** `--font-ui`. */
    val ui: FontFamily = FontFamily(
        Font(R.font.space_grotesk_regular, FontWeight.Normal),
        Font(R.font.space_grotesk_medium, FontWeight.Medium),
        // The static release has no SemiBold; take it from the variable font.
        Font(
            R.font.space_grotesk_variable,
            FontWeight.SemiBold,
            variationSettings = FontVariation.Settings(FontVariation.weight(600)),
        ),
        Font(R.font.space_grotesk_bold, FontWeight.Bold),
    )

    /** `--font-mono`. */
    val mono: FontFamily = FontFamily(
        Font(R.font.space_mono_regular, FontWeight.Normal),
        Font(R.font.space_mono_italic, FontWeight.Normal, FontStyle.Italic),
        Font(R.font.space_mono_bold, FontWeight.Bold),
        Font(R.font.space_mono_bold_italic, FontWeight.Bold, FontStyle.Italic),
    )

    /** `--font-card`: Zen Kaku Gothic New, which also covers Latin. */
    val card: FontFamily = FontFamily(
        Font(R.font.zen_kaku_gothic_new_regular, FontWeight.Normal),
        Font(R.font.zen_kaku_gothic_new_medium, FontWeight.Medium),
        Font(R.font.zen_kaku_gothic_new_bold, FontWeight.Bold),
    )
}

/** Sizes, spacing, and radii of tokens.css. */
object InzaTokens {
    val textLabel = 13.sp
    val textMeta = 13.sp
    val textBody = 16.sp
    val textHeading = 20.sp
    val textTitle = 28.sp
    val textCardWord = 72.sp
    val textCardSentence = 26.sp
    val textCardAnswer = 22.sp

    val s1 = 4.dp
    val s2 = 8.dp
    val s3 = 12.dp
    val s4 = 16.dp
    val s6 = 24.dp
    val s8 = 32.dp
    val s12 = 48.dp

    val hSm = 36.dp
    val hMd = 44.dp

    val r1 = 4.dp
    val r2 = 8.dp
    val r3 = 10.dp
    val r4 = 14.dp
}

val LocalInzaColors = staticCompositionLocalOf { InzaColors.Light }

@Composable
fun InzaTheme(dark: Boolean, content: @Composable () -> Unit) {
    CompositionLocalProvider(
        LocalInzaColors provides if (dark) InzaColors.Dark else InzaColors.Light,
        content = content,
    )
}
