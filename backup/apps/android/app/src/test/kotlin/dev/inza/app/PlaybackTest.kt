package dev.inza.app

import dev.inza.app.media.VideoHandle
import dev.inza.app.media.playToEnd
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** Autoplay waits for a video to end, but never without a limit. */
@OptIn(ExperimentalCoroutinesApi::class)
class PlaybackTest {
    /** A video on virtual time: it moves until [stopsAtMs] and ends at [endsAtMs], if ever. */
    private class FakeVideo(
        val scope: TestScope,
        val lengthMs: Long?,
        val stopsAtMs: Long = Long.MAX_VALUE,
        val endsAtMs: Long? = null,
    ) : VideoHandle {
        private var startedAt = 0L
        private val now get() = scope.testScheduler.currentTime - startedAt

        override fun start() {
            startedAt = scope.testScheduler.currentTime
        }

        override fun pause() {}
        override val ended get() = endsAtMs != null && now >= endsAtMs
        override val positionMs get() = minOf(now, stopsAtMs)
        override val durationMs get() = lengthMs
    }

    @Test
    fun aVideoThatEndsIsWaitedForToItsEnd() = runTest {
        playToEnd(FakeVideo(this, lengthMs = 20_000, endsAtMs = 20_000))
        assertEquals(20_000L, testScheduler.currentTime)
    }

    @Test
    fun aVideoThatNeverEndsIsLeftSoonAfterItsLength() = runTest {
        // The decoder keeps the clock moving, but the end never comes.
        playToEnd(FakeVideo(this, lengthMs = 2_000))
        assertEquals(5_000L, testScheduler.currentTime)
    }

    @Test
    fun aVideoThatStopsMovingIsLeftAfterFiveSeconds() = runTest {
        // A long video that hangs after 1 s, or that the learner paused.
        playToEnd(FakeVideo(this, lengthMs = 600_000, stopsAtMs = 1_000))
        assertEquals(6_000L, testScheduler.currentTime)
    }

    @Test
    fun aVideoThatNeverStartsIsLeftAfterFiveSeconds() = runTest {
        playToEnd(FakeVideo(this, lengthMs = null, stopsAtMs = 0))
        assertEquals(5_000L, testScheduler.currentTime)
    }
}
