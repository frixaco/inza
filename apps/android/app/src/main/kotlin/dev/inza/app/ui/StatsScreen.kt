package dev.inza.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.LayoutDirection
import dev.inza.app.core.DayReviews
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
            SectionHeading("Reviews · one year")
            Panel {
                Row(Modifier.fillMaxWidth().padding(vertical = 14.dp)) {
                    Stat("Today", number(stats.reviewsToday), Modifier.weight(1f))
                    Stat("Streak", "${number(stats.streakDays)} d", Modifier.weight(1f))
                    Stat("Retention", percent(stats.retention.retention), Modifier.weight(1f), if (stats.retention.retention == null) c.ink3 else c.goodInk)
                    Stat("Reviews", number(stats.totalReviews), Modifier.weight(1f))
                }
                if (stats.reviewsPerDay.isNotEmpty()) ReviewHeatmap(stats.reviewsPerDay)
            }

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

/** The day of the week of a day number (days since 1970-01-01, a Thursday): 0 is Monday. */
internal fun weekday(day: Int): Int = Math.floorMod(day + 3, 7)

/**
 * The heat level (0–4) of each count, as on web, the CLI and iOS: 0
 * without reviews, else the quartile of the learner's own days with
 * reviews that the count reaches; the busiest days are 4.
 */
internal fun heatLevels(counts: List<Int>): List<Int> {
    val busy = counts.filter { it > 0 }.sorted()
    return counts.map { n ->
        if (n <= 0) return@map 0
        // Days with at most n reviews.
        var lo = 0
        var hi = busy.size
        while (lo < hi) {
            val mid = (lo + hi) / 2
            if (busy[mid] <= n) lo = mid + 1 else hi = mid
        }
        (4 * lo + busy.size - 1) / busy.size
    }
}

private val HeatCell = 16.dp
private val HeatGap = 4.dp

/** Room for today's ring, which the scroll would clip (`.heatmap` padding). */
private val HeatPad = 4.dp

/**
 * The ReviewHeatmap (design system B.9): one cell per day, a column per
 * week, Monday at the top, oldest first. Today has the orange ring and the
 * rest of this week the future outline. It scrolls sideways and opens
 * scrolled to today.
 */
@Composable
private fun ReviewHeatmap(days: List<DayReviews>) {
    val c = LocalInzaColors.current
    val lead = weekday(days.first().day)
    val weeks = (lead + days.size + 6) / 7
    val levels = remember(days) { heatLevels(days.map { it.reviews }) }
    val heat = listOf(c.sunk, c.heat1, c.heat2, c.heat3, c.ink)
    val step = HeatCell + HeatGap
    // The scroll keeps a value past its end at the end: today.
    val scroll = rememberScrollState(Int.MAX_VALUE)
    Column {
        Box(
            Modifier
                // The ring's room lies outside the panel's text edge (`.heatmap` margin −4px).
                .layout { m, k ->
                    val pad = HeatPad.roundToPx()
                    val p = m.measure(k.copy(minWidth = 0, maxWidth = k.maxWidth + 2 * pad))
                    layout(p.width - 2 * pad, p.height) { p.place(-pad, 0) }
                }
                .horizontalScroll(scroll)
                .semantics {
                    contentDescription = "Reviews per day, last $weeks weeks. Today ${count(days.last().reviews, "review")}, " +
                        "at most ${number(days.maxOf { it.reviews })} in one day."
                },
        ) {
            Canvas(Modifier.padding(HeatPad).size(step * weeks - HeatGap, step * 7 - HeatGap)) {
                val cell = HeatCell.toPx()
                val s = step.toPx()
                val rtl = layoutDirection == LayoutDirection.Rtl
                val radius = CornerRadius(4.dp.toPx())
                for (slot in lead until weeks * 7) {
                    val x0 = (slot / 7) * s
                    val at = Offset(if (rtl) size.width - x0 - cell else x0, (slot % 7) * s)
                    val day = slot - lead
                    if (day >= levels.size) {
                        // This week after today (`.is-future`).
                        val w = 1.dp.toPx()
                        drawRoundRect(c.line, at + Offset(w / 2, w / 2), Size(cell - w, cell - w), CornerRadius(3.5.dp.toPx()), style = Stroke(w))
                        continue
                    }
                    if (day == levels.size - 1) {
                        // Today (`.is-today`): a 1.5 dp gap in the panel's color, then a 1.5 dp orange ring.
                        val ring = 3.dp.toPx()
                        val gap = 1.5.dp.toPx()
                        drawRoundRect(c.orange, at - Offset(ring, ring), Size(cell + 2 * ring, cell + 2 * ring), CornerRadius(7.dp.toPx()))
                        drawRoundRect(c.surface, at - Offset(gap, gap), Size(cell + 2 * gap, cell + 2 * gap), CornerRadius(5.5.dp.toPx()))
                    }
                    drawRoundRect(heat[levels[day]], at, Size(cell, cell), radius)
                }
            }
        }
        // `.heatmap__legend`: Less, the five levels, More, and the weeks.
        Row(Modifier.fillMaxWidth().padding(top = 12.dp, bottom = 16.dp).clearAndSetSemantics {}, verticalAlignment = Alignment.CenterVertically) {
            T("Less", Type.meta, c.ink3)
            Spacer(Modifier.width(10.dp))
            heat.forEach {
                Box(Modifier.padding(end = 4.dp).size(11.dp).background(it, RoundedCornerShape(3.dp)))
            }
            Spacer(Modifier.width(6.dp))
            T("More", Type.meta, c.ink3)
            Spacer(Modifier.weight(1f))
            T("$weeks weeks", Type.meta, c.ink3)
        }
    }
}
