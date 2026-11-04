package dev.inza.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import dev.inza.app.core.ForecastDay
import dev.inza.app.core.Stats
import dev.inza.app.core.TrueRetention
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.CountsHead
import dev.inza.app.ui.components.CountsRow
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.Led
import dev.inza.app.ui.components.Meter
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.SectionHeading
import dev.inza.app.ui.components.Segmented
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Stat
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import java.util.Locale
import kotlin.math.roundToInt

@Composable
fun StatsScreen(ctx: ScreenContext, deckId: String?) {
    var days by remember { mutableIntStateOf(30) }
    val loaded by ctx.graph.core.observe(deckId, days) { stats(deckId, days) to deckId?.let { deck(it).title } }
    val title = loaded.value?.second?.let { "Stats · $it" } ?: "Stats"
    Screen(title, ctx.nav::pop, "stats") {
        val stats = loaded.value?.first
        when {
            stats != null -> StatsContent(stats, days) { days = it }
            else -> LoadPlaceholder(loaded, "Counting…")
        }
    }
}

@Composable
fun StatsContent(stats: Stats, days: Int, onDays: (Int) -> Unit) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Centered {
            SectionHeading("Today")
            Panel {
                Row(Modifier.fillMaxWidth().padding(vertical = 14.dp)) {
                    Stat("Reviewed", number(stats.reviewsToday), Modifier.weight(1f))
                    Stat("Time", spentLabel(stats.timeTodayMs), Modifier.weight(1f))
                    Stat(
                        "Per card",
                        if (stats.reviewsToday == 0) "—" else spentLabel(stats.timeTodayMs / stats.reviewsToday),
                        Modifier.weight(1f),
                    )
                }
                Divider()
                SettingRow("Due now", "New, learning, and due cards left today.") {
                    Column {
                        CountsHead()
                        CountsRow(stats.due)
                    }
                }
            }

            SectionHeading("Cards", count(stats.totalCards, "card") + " in total.")
            Panel {
                val total = stats.totalCards.coerceAtLeast(1).toFloat()
                Share("New", stats.newCards, stats.newCards / total, c.easy)
                Share("Learning", stats.learningCards, stats.learningCards / total, c.again)
                Share("Review", stats.reviewCards, stats.reviewCards / total, c.good)
                Share("Suspended", stats.suspendedCards, stats.suspendedCards / total, c.ink3)
                if (stats.archivedCards > 0) {
                    Divider()
                    SettingRow("Archived", "Removed from a deck, kept with their history: ${number(stats.archivedCards)}.")
                }
            }

            SectionHeading("Retention", "Reviews passed, not counting learning steps. Mature cards wait 21 days or more.")
            RetentionPanel(stats.retention)

            SectionHeading("Due ahead", "Learning and review cards due each day, from today.")
            Segmented(listOf(7 to "Week", 30 to "Month", 90 to "3 months"), days, onDays)
            Spacer(Modifier.height(12.dp))
            Panel {
                if (stats.forecast.all { it.learning + it.review == 0 }) {
                    T("Nothing is due in the next ${stats.forecast.size} days.", Type.small, c.ink2, Modifier.padding(vertical = 14.dp))
                } else {
                    Forecast(stats.forecast)
                }
            }
            Spacer(Modifier.height(48.dp))
        }
    }
}

@Composable
private fun Share(label: String, n: Int, fraction: Float, color: Color) {
    val c = LocalInzaColors.current
    Column(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth()) {
            T(label, Type.name, c.ink, Modifier.weight(1f))
            T(number(n), Type.name.copy(fontFeatureSettings = "tnum"), c.ink2)
        }
        Meter(fraction, color = color)
    }
}

private fun percent(x: Float?): String = x?.let { String.format(Locale.getDefault(), "%.1f%%", it * 100) } ?: "—"

@Composable
private fun RetentionPanel(r: TrueRetention) {
    Panel {
        Row(Modifier.fillMaxWidth().padding(vertical = 14.dp)) {
            Stat("All", percent(r.retention), Modifier.weight(1f))
            Stat("Young", percent(r.youngRetention), Modifier.weight(1f))
            Stat("Mature", percent(r.matureRetention), Modifier.weight(1f))
        }
        Divider()
        val young = r.youngPassed + r.youngFailed
        val mature = r.maturePassed + r.matureFailed
        SettingRow(
            "Reviews counted",
            if (young + mature == 0) "None yet." else "${number(young)} young (${number(r.youngFailed)} forgotten) · ${number(mature)} mature (${number(r.matureFailed)} forgotten)",
        )
    }
}

/** A bar per day, review below learning, in their queue inks; today first. */
@Composable
private fun Forecast(days: List<ForecastDay>) {
    val c = LocalInzaColors.current
    val most = days.maxOfOrNull { it.learning + it.review }?.coerceAtLeast(1) ?: 1
    val total = days.sumOf { it.learning + it.review }
    Column(Modifier.padding(vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) { Led(c.good); T("Review", Type.meta, c.ink2) }
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) { Led(c.again); T("Learning", Type.meta, c.ink2) }
            Spacer(Modifier.weight(1f))
            T("Most in a day: ${number(most)}", Type.meta, c.ink3)
        }
        Canvas(
            Modifier
                .fillMaxWidth()
                .height(140.dp)
                .semantics { contentDescription = "${count(total, "card")} due in the next ${days.size} days, at most ${number(most)} in a day" },
        ) {
            if (days.isEmpty()) return@Canvas
            val gap = if (days.size > 40) 1.dp.toPx() else 3.dp.toPx()
            val w = ((size.width - gap * (days.size - 1)) / days.size).coerceAtLeast(1f)
            val radius = CornerRadius((w / 4).coerceAtMost(3.dp.toPx()))
            drawLine(c.line, Offset(0f, size.height), Offset(size.width, size.height), 1.dp.toPx())
            days.forEachIndexed { i, d ->
                val x = i * (w + gap)
                val review = size.height * d.review / most
                val learning = size.height * d.learning / most
                if (review > 0) drawRoundRect(c.good, Offset(x, size.height - review), Size(w, review), radius)
                if (learning > 0) drawRoundRect(c.again, Offset(x, size.height - review - learning), Size(w, learning), radius)
            }
        }
        Row(Modifier.fillMaxWidth()) {
            T("Today", Type.meta, c.ink3, Modifier.weight(1f))
            T("in ${(days.size - 1).coerceAtLeast(0)} days", Type.meta, c.ink3)
        }
        T("${count(total, "card")} due · ${number((total.toFloat() / days.size.coerceAtLeast(1)).roundToInt())} a day on average", Type.small, c.ink2)
    }
}
