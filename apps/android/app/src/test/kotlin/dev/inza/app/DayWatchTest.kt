package dev.inza.app

import dev.inza.app.core.Core
import dev.inza.app.core.DayWatch
import dev.inza.app.core.UserSettingsView
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.runTest
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.nio.file.Files
import java.time.Instant
import java.time.ZoneId

/** A new study day while the app is open: the screens read again ([Core.changes]) at the learner's day start. */
@OptIn(ExperimentalCoroutinesApi::class)
// In the sandbox like every test that loads the core: the core keeps the callbacks of one class loader (CoreTest).
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class DayWatchTest {
    private val dir: File = Files.createTempDirectory("inza-day").toFile()

    @After
    fun close() {
        dir.deleteRecursively()
    }

    private fun ms(at: String) = Instant.parse(at).toEpochMilli()

    @Test
    fun theNextDayStartIsInTheAccountsZoneAcrossADaylightSavingChange() {
        val tashkent = ZoneId.of("Asia/Tashkent")
        assertEquals(ms("2026-10-31T23:00:00Z"), DayWatch.nextDayStart(ms("2026-10-31T22:00:00Z"), 4, tashkent))
        // At the day start itself, the next one is tomorrow's.
        assertEquals(ms("2026-11-01T23:00:00Z"), DayWatch.nextDayStart(ms("2026-10-31T23:00:00Z"), 4, tashkent))
        // New York leaves daylight saving on 1 November 2026: 04:00 EST is 09:00 UTC, not 08:00.
        val ny = ZoneId.of("America/New_York")
        assertEquals(ms("2026-11-01T09:00:00Z"), DayWatch.nextDayStart(ms("2026-10-31T09:30:00Z"), 4, ny))
    }

    @Test
    fun theScreensReadAgainAtTheDayStartAndAfterASleep() = runTest {
        val core = Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath))
        runBlocking {
            val view = core.userSettings()
            core.setUserSettings(view.copy(settings = view.settings.copy(timezone = "Asia/Tashkent", dayStartHour = 4)))
        }
        val start = ms("2026-10-31T22:00:00Z") // 03:00 in Tashkent
        // The wall clock; [slept] moves it as a deep sleep does, while timers stand still.
        var slept = 0L
        val watch = DayWatch(core, backgroundScope) { start + testScheduler.currentTime + slept }
        watch.start()
        // The settings read runs on the core's thread, outside virtual time.
        while (watch.nextDayStartMs == Long.MAX_VALUE) Thread.sleep(5).also { testScheduler.runCurrent() }
        assertEquals(ms("2026-10-31T23:00:00Z"), watch.nextDayStartMs)

        val before = core.changes.value
        testScheduler.advanceTimeBy(60 * 60_000L - 1)
        testScheduler.runCurrent()
        assertEquals("not before the day start", before, core.changes.value)
        testScheduler.advanceTimeBy(1_002)
        testScheduler.runCurrent()
        assertEquals("the new day", before + 1, core.changes.value)

        // Back in the foreground before the next day start: nothing. After it (the timer slept with the phone): read again.
        while (watch.nextDayStartMs != ms("2026-11-01T23:00:00Z")) Thread.sleep(5).also { testScheduler.runCurrent() }
        watch.check()
        assertEquals(before + 1, core.changes.value)
        slept = 24 * 60 * 60_000L
        watch.check()
        assertEquals(before + 2, core.changes.value)
    }
}
