package dev.inza.app

import android.os.Debug
import android.util.Log
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performTextReplacement
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.inza.app.core.Core
import dev.inza.app.core.Grade
import dev.inza.app.core.ImportChoices
import dev.inza.app.core.SearchQuery
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.util.zip.ZipEntry

/**
 * Large decks and hard cards, signed out (no server). Each step logs its
 * time under the tag `InzaStress` (`adb logcat -s InzaStress`); the numbers
 * go in the report. `-e notes N` sets the size of the large deck
 * (default 30 000).
 */
@RunWith(AndroidJUnit4::class)
class StressTest {
    @get:Rule
    val compose = createAndroidComposeRule<MainActivity>()

    private val d = Driver(compose)
    private val core get() = d.graph.core

    @get:Rule
    val onFailure = d.screenshotOnFailure()

    @Before
    fun setUp() {
        d.graph.account.signOut()
        runBlocking {
            core.decks().forEach { core.deleteDeck(it.id) }
            // The day starts 12 hours from now: learning cards answered just before a day start
            // are due tomorrow, and 20 answers would end in "Done for today".
            val view = core.userSettings()
            val hour = (java.time.ZonedDateTime.now(java.time.ZoneOffset.UTC).hour + 12) % 24
            core.setUserSettings(view.copy(settings = view.settings.copy(timezone = "UTC", dayStartHour = hour)))
        }
    }

    private fun <T> timed(label: String, block: () -> T): T {
        val start = System.nanoTime()
        val r = block()
        log("$label: ${(System.nanoTime() - start) / 1_000_000} ms")
        return r
    }

    private fun log(line: String) = Log.i("InzaStress", line)

    private fun memory() {
        val mi = Debug.MemoryInfo().also(Debug::getMemoryInfo)
        val rt = Runtime.getRuntime()
        log("memory: pss ${mi.totalPss / 1024} MB, java heap ${(rt.totalMemory() - rt.freeMemory()) shr 20} MB, native ${Debug.getNativeHeapAllocatedSize() shr 20} MB")
        // Where the PSS is: the same summary as `dumpsys meminfo` (KB).
        log("memory parts (MB): " + mi.memoryStats.entries.joinToString(", ") { (k, v) -> "${k.removePrefix("summary.")} ${v.toInt() / 1024}" })
    }

    @Test
    fun aDeckWithTensOfThousandsOfNotes() {
        val notes = d.arg("notes")?.toInt() ?: 30_000
        val id = "stress/large-${System.currentTimeMillis()}"
        val file = timed("write package of $notes notes") { d.generatedPackage(id, "Large deck", notes) }
        memory()
        val pkg = timed("prepare") { runBlocking { core.prepareImport(file.absolutePath) } }
        val preview = timed("preview") { runBlocking { core.previewImport(pkg, ImportChoices()) } }
        assertEquals(notes, preview.added.size)
        val deck = timed("apply") { runBlocking { core.applyImport(pkg, ImportChoices()).deckId } }
        memory()

        val before = timed("deck counts (summaries)") { runBlocking { core.summaries() } }.first.single { it.deck.id == deck }.counts
        // An answer on another connection, as a sync pull writes: the screens' connection reads only what changed (core_changes).
        val other = AccountStore.open(java.io.File(d.instrumentation.targetContext.filesDir, "account/${d.graph.database}").absolutePath)
        val pulled = Core(other)
        runBlocking { pulled.answer(pulled.next(deck).second!!.cardId, Grade.Good, 1_000, deck) }
        val counts = timed("deck counts after another connection's commit") { runBlocking { core.summaries() } }
        assertEquals(before.new - 1, counts.first.single { it.deck.id == deck }.counts.new)
        runBlocking { pulled.undo() }
        other.close()
        coldStudyLoad(deck, notes)
        // One study step in the core alone: the next card, its back, the intervals, and an answer.
        val first = timed("core: next card") { runBlocking { core.next(deck).second!!.cardId } }
        timed("core: show back") { runBlocking { core.show(first, back = true) } }
        timed("core: preview answers") { runBlocking { core.previewAnswers(first) } }
        timed("core: answer") { runBlocking { core.answer(first, Grade.Good, 1_000, deck) } }
        runBlocking { core.undo() }
        timed("deck list shows the deck") {
            compose.waitUntil(60_000) { compose.onAllNodes(hasText("Large deck")).fetchSemanticsNodes().isNotEmpty() }
        }
        d.screenshot("stress-home")

        // Every row in one read, as Browse read them before it read pages: the memory it took.
        val all = timed("search all cards") { runBlocking { core.search(SearchQuery(deck = deck)).rows } }
        assertEquals(notes, all.size)
        memory()
        val hit = timed("search one text") { runBlocking { core.search(SearchQuery(deck = deck, text = "Question ${notes - 7} of")).rows } }
        assertTrue(hit.isNotEmpty())
        fun rowAt(i: Int) = runBlocking { core.search(SearchQuery(deck = deck, offset = i, limit = 1)).rows.single().sortField }

        // Browse: open, scroll to the end and to the middle (each shows its page), search.
        timed("browse opens with its list") {
            d.waitFor("Browse").performClick()
            compose.waitUntil(60_000) { compose.onAllNodes(hasTestTag("browse-list")).fetchSemanticsNodes().isNotEmpty() }
        }
        memory()
        val last = rowAt(notes - 1)
        timed("browse scrolls to the last card") {
            compose.onNodeWithTag("browse-list").performScrollToIndex(notes - 1)
            d.waitFor(last, 30_000)
        }
        val middle = rowAt(notes / 2)
        timed("browse scrolls back to the middle") {
            compose.onNodeWithTag("browse-list").performScrollToIndex(notes / 2)
            d.waitFor(middle, 30_000)
        }
        memory()
        d.screenshot("stress-browse")
        timed("browse search shows the hit") {
            compose.onAllNodes(hasText("Search cards") or androidx.compose.ui.test.hasContentDescription("Search cards"))[0]
                .performTextReplacement("Question ${notes - 7} of")
            compose.waitUntil(60_000) { compose.onAllNodes(hasText("Question ${notes - 7} of", substring = true)).fetchSemanticsNodes().size >= 2 }
        }
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }

        // Study 20 cards through the UI.
        compose.waitUntil(20_000) { compose.onAllNodes(hasText("Large deck")).fetchSemanticsNodes().isNotEmpty() }
        timed("study opens on its first card") {
            compose.onNodeWithText("Large deck").performClick()
            compose.waitUntil(30_000) { compose.onAllNodes(hasTestTag("reveal")).fetchSemanticsNodes().isNotEmpty() }
        }
        val start = System.nanoTime()
        repeat(20) {
            compose.onNodeWithTag("reveal").performClick()
            compose.waitUntil(30_000) { compose.onAllNodes(hasTestTag("grades")).fetchSemanticsNodes().isNotEmpty() }
            d.waitFor("Good").performClick()
            compose.waitUntil(30_000) { compose.onAllNodes(hasTestTag("reveal")).fetchSemanticsNodes().isNotEmpty() }
        }
        log("study: 20 cards, ${(System.nanoTime() - start) / 1_000_000 / 20} ms per reveal and grade")
        memory()
        d.screenshot("stress-study")
    }

    /**
     * A cold study load, as at app start: a new connection (no study index
     * in memory), then the first card with its counts (`study_next`, what
     * study opens with), and on another new connection the deck list's
     * counts (`summaries`). The core reads both from its narrow queue
     * table (`core_queue`, SYNC §13). The open alone too. Medians of 5.
     */
    private fun coldStudyLoad(deck: String, notes: Int) {
        val path = java.io.File(d.instrumentation.targetContext.filesDir, "account/${d.graph.database}").absolutePath
        val open = mutableListOf<Long>()
        val next = mutableListOf<Long>()
        val counts = mutableListOf<Long>()
        fun <T> ms(into: MutableList<Long>, block: () -> T): T {
            val start = System.nanoTime()
            return block().also { into += (System.nanoTime() - start) / 1_000_000 }
        }
        fun <T> cold(block: suspend (Core) -> T): T {
            val store = AccountStore.open(path)
            try {
                return runBlocking { block(Core(store)) }
            } finally {
                store.close()
            }
        }
        repeat(5) {
            ms(open) { cold { it.undoLabel() } }
            val first = ms(next) { cold { it.next(deck) } }
            assertTrue(first.second != null && first.first.counts.new > 0)
            val decks = ms(counts) { cold { it.summaries() } }
            assertTrue(decks.first.single { it.deck.id == deck }.counts.new > 0)
        }
        fun median(x: List<Long>) = x.sorted()[x.size / 2]
        log("cold open (no card read), $notes notes: ${median(open)} ms ($open)")
        log("cold first card and counts (study_next), $notes notes: ${median(next)} ms ($next)")
        log("cold deck counts (summaries), $notes notes: ${median(counts)} ms ($counts)")
    }

    @Test
    fun hardCardsRender() {
        val id = "stress/hard-${System.currentTimeMillis()}"
        val file = d.zip("hard") { zip ->
            zip.putNextEntry(ZipEntry("deck.yaml"))
            zip.write("format: open-deck\nid: $id\ntitle: Hard cards\nlanguage: en\n".toByteArray())
            zip.putNextEntry(ZipEntry("notes/hard.yaml"))
            zip.write(hardNotes().toByteArray())
        }
        val deck = timed("import hard cards") {
            runBlocking { core.applyImport(core.prepareImport(file.absolutePath), ImportChoices()).deckId }
        }
        val rows = runBlocking { core.search(SearchQuery(deck = deck)).rows }
        assertEquals(HARD.size, rows.size)
        compose.waitUntil(20_000) { compose.onAllNodes(hasText("Hard cards")).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Hard cards").performClick()
        for ((i, name) in HARD.withIndex()) {
            timed("hard card $name: front") {
                compose.waitUntil(30_000) { compose.onAllNodes(hasTestTag("reveal")).fetchSemanticsNodes().isNotEmpty() }
                compose.waitForIdle()
            }
            d.screenshot("hard-$i-$name-front")
            timed("hard card $name: back") {
                compose.onNodeWithTag("reveal").performClick()
                compose.waitUntil(30_000) { compose.onAllNodes(hasTestTag("grades")).fetchSemanticsNodes().isNotEmpty() }
                compose.waitForIdle()
            }
            d.screenshot("hard-$i-$name-back")
            d.waitFor("Good").performClick()
        }
        memory()
    }

    private fun hardNotes(): String = buildString {
        fun note(id: String, prompt: String, answer: String) {
            append("  - id: $id\n    type: prompt_response\n    prompt: |\n")
            prompt.lines().forEach { append("      ").append(it).append('\n') }
            append("    answer: |\n")
            answer.lines().forEach { append("      ").append(it).append('\n') }
        }
        append("notes:\n")
        // 1. A large table: 400 rows.
        note("big-table", "<p>Which row holds 399?</p>",
            "<table><thead><tr><th>n</th><th>square</th><th>word</th></tr></thead><tbody>" +
                (0 until 400).joinToString("") { "<tr><td>$it</td><td>${it * it}</td><td>row number $it</td></tr>" } +
                "</tbody></table>")
        // 2. Deep nesting at the validator's limit (64): 30 blockquotes, a paragraph, 32 inline levels.
        note("deep", "<p>How deep?</p>",
            "<blockquote>".repeat(30) + "<p>" + "<em><strong>".repeat(16) + "deep" + "</strong></em>".repeat(16) + "</p>" + "</blockquote>".repeat(30))
        // 3. MathML: a long continued fraction and a matrix.
        note("math", "<p>Evaluate</p><math display=\"block\">" +
            "<mrow>" + "<mn>1</mn><mo>+</mo><mfrac><mn>1</mn><mrow>".repeat(12) + "<mn>1</mn>" + "</mrow></mfrac>".repeat(12) + "</mrow></math>",
            "<math display=\"block\"><mrow><mo>(</mo><mtable>" +
                (1..6).joinToString("") { r -> "<mtr>" + (1..6).joinToString("") { c -> "<mtd><msup><mi>x</mi><mn>${r * c}</mn></msup></mtd>" } + "</mtr>" } +
                "</mtable><mo>)</mo></mrow></math><p>" + (1..40).joinToString(" ") { "<math><msqrt><mn>$it</mn></msqrt></math>" } + "</p>")
        // 4. Odd Unicode: right-to-left, combining marks, ZWJ emoji, astral CJK, long words.
        note("unicode", "<p dir=\"rtl\" lang=\"ar\">ما هذا؟ English في الوسط</p><p lang=\"he\" dir=\"rtl\">שלום עולם</p>",
            "<p>Z̤͔ͧ̑̓ä͖̭̈̇lͮ̒ͫǧ̗͚̚o̙̔ͮ̇͐̇ 👩‍👩‍👧‍👦 🏳️‍🌈 🇺🇿 𠀋𡈽𡌛</p><p>" + "Donaudampfschifffahrtsgesellschaftskapitän".repeat(4) + "</p>" +
                "<p lang=\"ja\"><ruby>漢字<rt>かんじ</rt></ruby>と&#x200B;ゼロ幅スペース</p><p>&#xFEFF;BOM, &#x202E;override&#x202C; end</p>")
        // 5. A large plain text: 30 000 characters.
        note("long-text", "<p>Read this</p>", "<p>" + (1..3000).joinToString(" ") { "word$it" } + "</p>")
    }

    private companion object {
        val HARD = listOf("big-table", "deep", "math", "unicode", "long-text")
    }
}
