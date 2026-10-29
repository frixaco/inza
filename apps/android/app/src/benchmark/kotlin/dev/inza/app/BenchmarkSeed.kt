package dev.inza.app

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Bundle
import dev.inza.app.core.ImportChoices
import kotlinx.coroutines.runBlocking
import java.io.File
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/**
 * Seeds the account for the macrobenchmarks, signed out:
 *
 *     adb shell content call --uri content://dev.inza.app.benchmark --method seed --arg 30000
 *
 * imports, once, a deck of `arg` notes ("Large deck"), 40 small decks (the
 * deck list scrolls), and a deck with one 400-row table ("Big table"). The
 * call returns when the imports are done. Only in the benchmark build.
 */
class BenchmarkSeed : ContentProvider() {
    override fun onCreate() = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle {
        check(method == "seed") { "unknown method $method" }
        val notes = arg?.toInt() ?: 30_000
        val app = context!!.applicationContext as InzaApplication
        val graph = app.graph.getOrThrow()
        graph.account.signOut()
        val core = graph.core
        val dir = File(context!!.cacheDir, "seed").apply { mkdirs() }
        runBlocking {
            val have = core.decks().map { it.id }.toSet()
            suspend fun import(id: String, title: String, notes: String) {
                if (id in have) return
                val file = File(dir, id.replace('/', '-') + ".zip")
                ZipOutputStream(file.outputStream()).use { zip ->
                    zip.putNextEntry(ZipEntry("deck.yaml"))
                    zip.write("format: open-deck\nid: $id\ntitle: $title\nlanguage: en\n".toByteArray())
                    zip.putNextEntry(ZipEntry("notes/notes.yaml"))
                    zip.write(notes.toByteArray())
                }
                core.applyImport(core.prepareImport(file.absolutePath), ImportChoices())
                file.delete()
            }
            import("bench/large", "Large deck", plain("Large deck", notes))
            for (i in 1..40) import("bench/small-$i", "Small deck %02d".format(i), plain("Small deck $i", 20))
            import("bench/table", "Big table", table())
        }
        return Bundle().apply { putInt("decks", runBlocking { core.decks().size }) }
    }

    private fun plain(title: String, notes: Int) = buildString {
        append("notes:\n")
        for (i in 0 until notes) {
            append("  - id: n$i\n    type: prompt_response\n    prompt: Question $i of $title\n    answer: Answer $i\n")
        }
    }

    /** The 400-row table of the stress test (StressTest.hardCardsRender). */
    private fun table() = buildString {
        append("notes:\n  - id: big-table\n    type: prompt_response\n    prompt: <p>Which row holds 399?</p>\n    answer: |\n      ")
        append("<table><thead><tr><th>n</th><th>square</th><th>word</th></tr></thead><tbody>")
        for (i in 0 until 400) append("<tr><td>$i</td><td>${i * i}</td><td>row number $i</td></tr>")
        append("</tbody></table>\n")
    }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?): Cursor? = null
    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?) = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?) = 0
}
