package dev.inza.benchmark

import androidx.benchmark.macro.CompilationMode
import androidx.benchmark.macro.ExperimentalMetricApi
import androidx.benchmark.macro.FrameTimingMetric
import androidx.benchmark.macro.MacrobenchmarkScope
import androidx.benchmark.macro.MemoryUsageMetric
import androidx.benchmark.macro.Metric
import androidx.benchmark.macro.StartupMode
import androidx.benchmark.macro.StartupTimingMetric
import androidx.benchmark.macro.TraceSectionMetric
import androidx.benchmark.macro.junit4.MacrobenchmarkRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import org.junit.BeforeClass
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The app's hot paths on a large collection: startup, the first card,
 * study steps, scrolling the deck list and the browser, a 400-row table,
 * and memory. Run on the project's emulators with the benchmark build:
 *
 *     ./gradlew :app:assembleBenchmark :benchmark:assembleBenchmark
 *     adb install -r app/build/outputs/apk/benchmark/app-benchmark.apk
 *     adb install -r benchmark/build/outputs/apk/benchmark/benchmark-benchmark.apk
 *     adb shell am instrument -w -e class dev.inza.benchmark.HotPaths \
 *         dev.inza.benchmark/androidx.test.runner.AndroidJUnitRunner
 *
 * `-e notes N` sets the size of the large deck (default 30 000);
 * `-e compilation full|none` chooses how the app is compiled (default: the
 * baseline profile, as installed from a store). [recompositions] needs
 * `-e androidx.benchmark.fullTracing.enable true`.
 */
@OptIn(ExperimentalMetricApi::class)
@RunWith(AndroidJUnit4::class)
class HotPaths {
    @get:Rule
    val rule = MacrobenchmarkRule()

    private fun bench(metrics: List<Metric>, iterations: Int = 5, startup: StartupMode? = null, setup: MacrobenchmarkScope.() -> Unit = {}, measure: MacrobenchmarkScope.() -> Unit) =
        rule.measureRepeated(
            packageName = PACKAGE,
            metrics = metrics,
            compilationMode = compilation,
            iterations = iterations,
            startupMode = startup,
            setupBlock = setup,
            measureBlock = measure,
        )

    @Test
    fun startupCold() = bench(listOf(StartupTimingMetric(), section("core.summaries"), section("core.issues"), MemoryUsageMetric(MemoryUsageMetric.Mode.Last)), startup = StartupMode.COLD, setup = { pressHome() }) {
        startActivityAndWait()
        waitForDecks()
    }

    @Test
    fun startupWarm() = bench(listOf(StartupTimingMetric()), startup = StartupMode.WARM, setup = { pressHome() }) {
        startActivityAndWait()
        waitForDecks()
    }

    /** From a tap on the large deck to its first card. */
    @Test
    fun firstCard() = bench(listOf(section("study.start"), section("core.next"), section("core.show"), FrameTimingMetric()),
        setup = { openApp() },
    ) {
        openDeck(LARGE)
    }

    /** Reveal and grade, five times. */
    @Test
    fun studyStep() = bench(listOf(
            section("study.reveal", TraceSectionMetric.Mode.Average),
            section("study.grade", TraceSectionMetric.Mode.Average),
            section("core.answer", TraceSectionMetric.Mode.Average),
            section("core.previewAnswers", TraceSectionMetric.Mode.Sum),
            section("core.summaries", TraceSectionMetric.Mode.Sum),
            FrameTimingMetric(),
            MemoryUsageMetric(MemoryUsageMetric.Mode.Max),
        ),
        setup = { openApp(); openDeck(LARGE) },
    ) {
        repeat(5) { studyOnce() }
    }

    /** The 400-row table card: its reveal and the frames that lay it out. */
    @Test
    fun tableReveal() = bench(listOf(section("study.reveal"), section("card.table", TraceSectionMetric.Mode.Sum), FrameTimingMetric()),
        setup = { openApp(); openDeck(TABLE) },
    ) {
        device.findObject(By.res("reveal")).click()
        device.wait(Until.hasObject(By.res("grades")), TIMEOUT)
        device.waitForIdle()
    }

    @Test
    fun deckListScroll() = bench(listOf(FrameTimingMetric()), setup = { openApp() }) {
        val list = device.findObject(By.res("deck-list"))
        list.setGestureMargin(device.displayWidth / 10)
        repeat(2) {
            list.fling(Direction.DOWN)
            list.fling(Direction.UP)
        }
    }

    @Test
    fun browseScroll() = bench(listOf(section("core.search"), FrameTimingMetric(), MemoryUsageMetric(MemoryUsageMetric.Mode.Max)),
        setup = { openApp() },
    ) {
        val list = openBrowse()
        repeat(3) { list.fling(Direction.DOWN) }
        repeat(3) { list.fling(Direction.UP) }
    }

    /** How often the main composables run in a study step and a browse scroll (needs fullTracing). */
    @Test
    fun recompositions() = bench(listOf(
            count("%HomeContent (%"),
            count("%StudyContent (%"),
            count("%CardView (%"),
            count("%BrowseRow (%"),
        ),
        iterations = 3,
        setup = { openApp(); openDeck(LARGE) },
    ) {
        repeat(3) { studyOnce() }
        device.pressBack()
        openBrowse().fling(Direction.DOWN)
    }

    private fun section(name: String, mode: TraceSectionMetric.Mode = TraceSectionMetric.Mode.First) =
        TraceSectionMetric(name, mode = mode)

    private fun count(name: String) =
        TraceSectionMetric(name, label = name.trim('%', ' ', '(').substringAfterLast('.'), mode = TraceSectionMetric.Mode.Count)

    companion object {
        const val PACKAGE = "dev.inza.app"
        const val LARGE = "Large deck"
        const val TABLE = "Big table"
        const val TIMEOUT = 60_000L

        private val args get() = InstrumentationRegistry.getArguments()

        val compilation: CompilationMode
            get() = when (args.getString("compilation")) {
                "none" -> CompilationMode.None()
                "full" -> CompilationMode.Full()
                else -> CompilationMode.Partial()
            }

        /** Imports the collection once (the app's BenchmarkSeed); it stays between runs. */
        @JvmStatic
        @BeforeClass
        fun seed() {
            val notes = args.getString("notes") ?: "30000"
            val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
            val out = device.executeShellCommand("content call --uri content://dev.inza.app.benchmark --method seed --arg $notes")
            check("decks=" in out) { "seeding failed: $out" }
            device.executeShellCommand("am force-stop $PACKAGE")
        }
    }
}

internal fun MacrobenchmarkScope.waitForDecks() {
    check(device.wait(Until.hasObject(By.text(HotPaths.LARGE)), HotPaths.TIMEOUT)) { "no deck list" }
}

/** A fresh process on the deck list. */
internal fun MacrobenchmarkScope.openApp() {
    killProcess()
    startActivityAndWait()
    waitForDecks()
}

/** Opens [title] from the deck list and waits for its first card. */
internal fun MacrobenchmarkScope.openDeck(title: String) {
    val list = device.findObject(By.res("deck-list"))
    var deck = device.findObject(By.text(title))
    while (deck == null && list.scroll(Direction.DOWN, 0.8f)) deck = device.findObject(By.text(title))
    deck!!.click()
    check(device.wait(Until.hasObject(By.res("reveal")), HotPaths.TIMEOUT)) { "no card in $title" }
}

/** Reveals the shown card and grades it Again, so it comes back (no daily limit runs out). */
internal fun MacrobenchmarkScope.studyOnce() {
    device.findObject(By.res("reveal")).click()
    val grades = device.wait(Until.findObject(By.res("grades")), HotPaths.TIMEOUT)
    grades.findObject(By.text("Again")).click()
    check(device.wait(Until.hasObject(By.res("reveal")), HotPaths.TIMEOUT)) { "no next card" }
}

/** From the deck list or a deck opened from it: opens Browse and returns its list, ready to fling. */
internal fun MacrobenchmarkScope.openBrowse(): UiObject2 {
    if (!device.hasObject(By.text("Browse"))) device.pressBack()
    device.wait(Until.findObject(By.text("Browse")), HotPaths.TIMEOUT).click()
    val list = device.wait(Until.findObject(By.res("browse-list")), HotPaths.TIMEOUT)
    list.setGestureMargin(device.displayWidth / 10)
    return list
}
