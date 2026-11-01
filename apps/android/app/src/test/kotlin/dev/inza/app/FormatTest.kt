package dev.inza.app

import dev.inza.app.core.Due
import dev.inza.app.core.Phase
import dev.inza.app.core.Schedule
import dev.inza.app.ui.count
import dev.inza.app.ui.daysLabel
import dev.inza.app.ui.durationLabel
import dev.inza.app.ui.inLabel
import dev.inza.app.ui.intervalLabel
import dev.inza.app.ui.sizeLabel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import java.util.Locale

/** The short labels of the design system (`10m`, `5d`, `3.2mo`, `1.4y`) at their unit boundaries. */
class FormatTest {
    private val locale = Locale.getDefault()

    @Before
    fun english() = Locale.setDefault(Locale.US)

    @After
    fun restore() = Locale.setDefault(locale)

    @Test
    fun aOneMinuteStepReadsOneMinuteWhenTheLabelIsMadeAMomentLater() {
        // The core computes `due` at its own now; the app formats it a few milliseconds later.
        val coreNow = 1_800_000_000_000L
        val again = Schedule(Phase.Learning, Due("at", ms = coreNow + 60_000), stepSecs = 60)
        assertEquals("1m", intervalLabel(again, coreNow + 4))
        val hard = Schedule(Phase.Learning, Due("at", ms = coreNow + 360_000), stepSecs = 360)
        assertEquals("6m", intervalLabel(hard, coreNow + 4))
    }

    @Test
    fun aReviewIntervalUsesDaysMonthsAndYears() {
        val review = Schedule(Phase.Review, Due("day", day = 20_000), intervalDays = 5)
        assertEquals("5d", intervalLabel(review, 0))
        assertEquals("29d", daysLabel(29))
        assertEquals("1mo", daysLabel(30))
        assertEquals("12mo", daysLabel(364))
        assertEquals("1y", daysLabel(365))
        assertEquals("1.5mo", daysLabel(45))
        assertEquals("3mo", daysLabel(91))
        assertEquals("1.4y", daysLabel(511))
    }

    @Test
    fun aValueThatRoundsUpMovesToTheNextUnit() {
        assertEquals("59m", durationLabel(59 * 60L))
        assertEquals("1h", durationLabel(59 * 60L + 40))
        assertEquals("23h", durationLabel(23 * 3_600L))
        assertEquals("1d", durationLabel(23 * 3_600L + 50 * 60))
        assertEquals("1.0 MB", sizeLabel(1_048_575))
        assertEquals("1023 B", sizeLabel(1_023))
    }

    @Test
    fun countsAndWaits() {
        assertEquals("1 card", count(1, "card"))
        assertEquals("1,204 cards", count(1_204, "card"))
        assertEquals("in 1 min", inLabel(30_000, 0))
        assertEquals("in 59 min", inLabel(58 * 60_000L + 1, 0))
        assertEquals("in 2 h", inLabel(90 * 60_000L, 0))
    }
}
