package dev.inza.app.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import java.time.Instant
import java.time.ZoneId
import java.time.ZonedDateTime

/**
 * The study day can change while the app is open: at the learner's day
 * start (a user setting, in the account's time zone), and when the clock or
 * the time zone of the phone changes. The core computes "due today" at each
 * call, so the screens only have to read again: this bumps [Core.changes]
 * when they should, as a pull does.
 */
class DayWatch(private val core: Core, private val scope: CoroutineScope, private val now: () -> Long = System::currentTimeMillis) {
    /** When the next study day starts, once it is known. */
    @Volatile var nextDayStartMs: Long = Long.MAX_VALUE
        private set

    fun start() {
        // Again after every change: the setting may have changed, here or by sync.
        scope.launch {
            core.changes.collectLatest {
                val settings = runCatching { core.userSettings().settings }.getOrNull() ?: return@collectLatest
                val zone = runCatching { ZoneId.of(settings.timezone) }.getOrDefault(ZoneId.systemDefault())
                val next = nextDayStart(now(), settings.dayStartHour, zone)
                nextDayStartMs = next
                // A second late, so the core is surely on the new day.
                delay(next - now() + 1_000)
                changed()
            }
        }
    }

    /** The clock or the time zone changed: "today" may be another day. */
    fun changed() = core.remoteChanged()

    /** The app returns to the foreground. A timer does not run while the phone sleeps. */
    fun check() {
        if (now() >= nextDayStartMs) changed()
    }

    companion object {
        /** The first time after [ms] when the clock in [zone] shows [hour]:00; across a daylight saving change, not 24 hours after the last one. */
        fun nextDayStart(ms: Long, hour: Int, zone: ZoneId): Long {
            val at = ZonedDateTime.ofInstant(Instant.ofEpochMilli(ms), zone)
            var start = at.toLocalDate().atTime(hour, 0).atZone(zone)
            if (!start.isAfter(at)) start = at.toLocalDate().plusDays(1).atTime(hour, 0).atZone(zone)
            return start.toInstant().toEpochMilli()
        }
    }
}
