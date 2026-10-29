package dev.inza.app.ui.components

import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.LocalInzaColors

/** The type scale of components.css (`.t-*`, `.legend`). */
object Type {
    val display = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 56.sp, lineHeight = 56.sp, letterSpacing = (-0.03).em)
    val title = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 28.sp, lineHeight = 34.sp, letterSpacing = (-0.015).em)
    val heading = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 20.sp, lineHeight = 26.sp, letterSpacing = (-0.01).em)
    val bar = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, lineHeight = 22.sp)
    val body = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 16.sp, lineHeight = 24.sp)
    val name = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 16.sp, lineHeight = 22.sp)
    val small = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 14.sp, lineHeight = 20.sp)
    val legend = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 18.sp)
    val meta = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 18.sp)
    val num = TextStyle(fontFamily = InzaFonts.mono, fontWeight = FontWeight.Normal, fontSize = 15.sp, lineHeight = 22.sp, fontFeatureSettings = "tnum")
    val stat = TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 22.sp, lineHeight = 28.sp, fontFeatureSettings = "tnum")
    val mono = TextStyle(fontFamily = InzaFonts.mono, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 18.sp)
}

/** Text in one style and color, ellipsized at [maxLines]. */
@Composable
fun T(
    text: String,
    style: TextStyle,
    color: Color = LocalInzaColors.current.ink,
    modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE,
    align: TextAlign? = null,
) {
    BasicText(
        text,
        modifier,
        style = style.copy(color = color, textAlign = align ?: style.textAlign),
        maxLines = maxLines,
        overflow = TextOverflow.Ellipsis,
    )
}
