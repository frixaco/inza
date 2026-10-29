package dev.inza.benchmark

import androidx.benchmark.macro.junit4.BaselineProfileRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.uiautomator.By
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.Until
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Writes the app's baseline profile: startup, study, and browse. Run it
 * like [HotPaths] with `-e class dev.inza.benchmark.BaselineProfile`, then
 * copy the `*-baseline-prof.txt` it writes under
 * `/sdcard/Android/media/dev.inza.benchmark/` to
 * `app/src/main/baseline-prof.txt`.
 */
@RunWith(AndroidJUnit4::class)
class BaselineProfile {
    @get:Rule
    val rule = BaselineProfileRule()

    @Test
    fun generate() = rule.collect(HotPaths.PACKAGE, maxIterations = 5, stableIterations = 2, includeInStartupProfile = true) {
        HotPaths.seed()
        pressHome()
        startActivityAndWait()
        waitForDecks()
        openDeck(HotPaths.LARGE)
        repeat(3) { studyOnce() }
        device.pressBack()
        if (!device.hasObject(By.text("Browse"))) device.pressBack()
        device.wait(Until.findObject(By.text("Browse")), HotPaths.TIMEOUT).click()
        val list = device.wait(Until.findObject(By.res("browse-list")), HotPaths.TIMEOUT)
        list.setGestureMargin(device.displayWidth / 10)
        list.fling(Direction.DOWN)
        list.fling(Direction.UP)
    }
}
