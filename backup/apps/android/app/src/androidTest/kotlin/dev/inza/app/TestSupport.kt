package dev.inza.app

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.util.Log
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.test.espresso.intent.Intents.intending
import androidx.test.espresso.intent.matcher.IntentMatchers.hasAction
import androidx.test.platform.app.InstrumentationRegistry
import dev.inza.app.sync.OkHttpTransport
import dev.inza.app.sync.SharedHttp
import dev.inza.app.sync.SyncOutcome
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.runBlocking
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.junit.rules.TestWatcher
import org.junit.runner.Description
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/**
 * What the instrumented tests share: the app's graph, waiting for text,
 * deck packages, the file picker, sign-in with the development issuer,
 * the fault proxy (`-e proxy <url>`, `apps/android/faults`), and a
 * second replica of the account in the test's process.
 */
class Driver(private val compose: AndroidComposeTestRule<*, *>) {
    val instrumentation: Instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = instrumentation.targetContext.applicationContext as InzaApplication
    val graph get() = app.graph.getOrThrow()
    val server: String? = InstrumentationRegistry.getArguments().getString("server")
    val proxy: String? = InstrumentationRegistry.getArguments().getString("proxy")

    init {
        // Each replica is a whole copy of the account; those of earlier tests would fill the disk.
        instrumentation.targetContext.cacheDir.listFiles { f -> f.name.startsWith("replica-") }?.forEach { it.deleteRecursively() }
    }

    fun arg(name: String): String? = InstrumentationRegistry.getArguments().getString(name)

    fun shell(command: String) {
        instrumentation.uiAutomation.executeShellCommand(command).close()
    }

    fun waitFor(text: String, timeoutMs: Long = 20_000): SemanticsNodeInteraction {
        compose.waitUntil(timeoutMs) { compose.onAllNodes(hasText(text, substring = true)).fetchSemanticsNodes().isNotEmpty() }
        return compose.onAllNodes(hasText(text, substring = true))[0]
    }

    /** Waits on real time for [done], outside the composition's idling. */
    fun until(what: String, timeoutMs: Long = 30_000, done: () -> Boolean) {
        val end = System.currentTimeMillis() + timeoutMs
        while (!done()) {
            check(System.currentTimeMillis() < end) { "timed out after $timeoutMs ms: $what" }
            Thread.sleep(50)
        }
    }

    /** Zips the androidTest asset folder [name] with [deckId] as its deck ID, into a file of the app, as a picker would hand it over. */
    fun packageFile(name: String, deckId: String): File {
        val assets = instrumentation.context.assets
        fun walk(path: String): List<String> = assets.list(path)!!.flatMap { child ->
            val p = "$path/$child"
            if (assets.list(p)!!.isEmpty()) listOf(p) else walk(p)
        }
        return zip("$name-${deckId.replace('/', '-')}") { zip ->
            for (path in walk(name)) {
                zip.putNextEntry(ZipEntry(path.removePrefix("$name/")))
                if (path.endsWith("/deck.yaml")) {
                    zip.write(assets.open(path).use { String(it.readBytes()) }.replace(Regex("id: \\S+"), "id: $deckId").toByteArray())
                } else {
                    assets.open(path).use { it.copyTo(zip) }
                }
                zip.closeEntry()
            }
        }
    }

    /**
     * A generated deck: [notes] prompt/answer notes, and when [blobBytes]
     * is set, one audio file of that many random bytes on the first note.
     */
    fun generatedPackage(deckId: String, title: String, notes: Int, blobBytes: Int = 0): File = zip("gen-${deckId.replace('/', '-')}") { zip ->
        zip.putNextEntry(ZipEntry("deck.yaml"))
        zip.write("format: open-deck\nid: $deckId\ntitle: $title\nlanguage: en\n".toByteArray())
        zip.putNextEntry(ZipEntry("notes/notes.yaml"))
        val w = zip.bufferedWriter()
        w.write("notes:\n")
        for (i in 0 until notes) {
            w.write("  - id: n$i\n    type: prompt_response\n    prompt:\n      - html: Question $i of $title\n")
            if (i == 0 && blobBytes > 0) w.write("        media:\n          - kind: audio\n            src: assets/audio/noise.mp3\n")
            w.write("    answer: Answer $i\n")
        }
        w.flush()
        if (blobBytes > 0) {
            zip.putNextEntry(ZipEntry("assets/audio/noise.mp3"))
            zip.write(kotlin.random.Random(deckId.hashCode()).nextBytes(blobBytes))
        }
    }

    /** A zip in the app's files, as a picker would hand it over. */
    fun zip(name: String, write: (ZipOutputStream) -> Unit): File {
        val out = File(instrumentation.targetContext.filesDir, "test/$name.zip").apply { parentFile!!.mkdirs() }
        ZipOutputStream(out.outputStream()).use(write)
        return out
    }

    fun answerPicker(action: String, uri: Uri) {
        intending(hasAction(action)).respondWith(Instrumentation.ActivityResult(Activity.RESULT_OK, Intent().setData(uri)))
    }

    /** Starts an import through the deck list's Import, the picker, and the preview's Apply. */
    fun importStart(file: File) {
        answerPicker(Intent.ACTION_OPEN_DOCUMENT, Uri.fromFile(file))
        // "Import a deck" on an empty deck list, else "Import".
        val button = hasClickAction() and (hasText("Import") or hasText("Import a deck"))
        val preview = hasTestTag("apply")
        // A tap while the deck list loads can land on a button that goes away: tap again.
        for (attempt in 1..3) {
            compose.waitUntil(20_000) { compose.onAllNodes(button).fetchSemanticsNodes().isNotEmpty() }
            compose.onAllNodes(button)[0].performClick()
            val opened = runCatching {
                compose.waitUntil(10_000) { compose.onAllNodes(hasTestTag("import")).fetchSemanticsNodes().isNotEmpty() }
            }.isSuccess
            if (opened) break
            Log.w("InzaTest", "import tap $attempt opened nothing")
        }
        compose.waitUntil(120_000) { compose.onAllNodes(preview).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("apply").performScrollTo().performClick()
    }

    /** Imports [file] and waits for the notice that it is done. */
    fun importPicked(file: File, title: String) {
        importStart(file)
        waitFor("Imported $title.", 120_000)
    }

    /** Signs in to [server] as [name] with the development issuer. */
    fun signIn(name: String) {
        graph.account.setServerUrl(server!!).getOrThrow()
        runBlocking { graph.signIn.begin(name) }
        // Another account opens its own database a moment later, on the main thread.
        until("the account's database open") { graph.database == graph.account.databaseName() }
        graph.sync.syncNow()
    }

    val outcome: SyncOutcome? get() = graph.sync.status.value.outcome

    /** True when the last sync reached the server and it confirmed every local change. */
    val settled: Boolean get() = (outcome as? SyncOutcome.Synced)?.waiting == 0 && !graph.sync.status.value.running

    /** [settled] by a sync that ended after [ms]: a change made at [ms] reached the server. */
    fun settledAfter(ms: Long): Boolean = settled && (graph.sync.status.value.lastSyncedMs ?: 0) >= ms

    /** Sends a command to the fault proxy, such as `mode?name=api&mode=pass`. */
    fun fault(command: String): String = http("POST", "$proxy/$command")

    /** A value both emulators see, through the proxy's control port. */
    fun mark(key: String, value: Any) = http("POST", "$proxy/mark?k=$key&v=$value")

    fun mark(key: String): String? = http("GET", "$proxy/mark?k=$key").ifEmpty { null }

    private fun http(method: String, url: String): String {
        val request = Request.Builder().url(url).method(method, if (method == "POST") ByteArray(0).toRequestBody() else null).build()
        return SharedHttp.newCall(request).execute().use { it.body!!.string() }
    }

    /**
     * Another device of the same account in this process: a new replica
     * that syncs from the server, to check what the server has.
     */
    fun replica(): AccountStore {
        val dir = File(instrumentation.targetContext.cacheDir, "replica-${System.nanoTime()}").apply { mkdirs() }
        val store = AccountStore.open(File(dir, "inza.sqlite").absolutePath)
        val token = runBlocking { graph.signIn.accessToken() }!!
        store.sync(OkHttpTransport(graph.account.serverUrl, token))
        return store
    }

    /** Keeps a screenshot for a person to look at (`adb pull` from the app's files). */
    fun save(bitmap: Bitmap, name: String) {
        val dir = File(instrumentation.targetContext.getExternalFilesDir(null), "e2e").apply { mkdirs() }
        File(dir, "$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    fun screenshot(name: String) = instrumentation.uiAutomation.takeScreenshot()?.let { save(it, name) }

    /** A rule that keeps a screenshot of each failure, to see what the screen showed. */
    fun screenshotOnFailure(name: (Description) -> String = { "failed-${it.methodName}" }) = object : TestWatcher() {
        override fun failed(e: Throwable, description: Description) {
            screenshot(name(description))
        }
    }
}

/** How many colors a picture has: a decoded photo has many, a placeholder a few. */
fun distinctColors(bitmap: Bitmap): Int {
    val pixels = IntArray(bitmap.width * bitmap.height)
    bitmap.copy(Bitmap.Config.ARGB_8888, false).getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
    return pixels.toSet().size
}
