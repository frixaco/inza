package dev.inza.app

import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.lifecycleScope
import dev.inza.app.core.DAMAGED
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.core.userMessage
import dev.inza.app.ui.START_OVER
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.DangerBtn
import dev.inza.app.ui.components.ButtonRow
import dev.inza.app.ui.Host
import dev.inza.app.ui.ImportSource
import dev.inza.app.ui.InzaApp
import dev.inza.app.ui.Notice
import dev.inza.app.ui.Route
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import java.io.File
import java.io.IOException
import java.io.OutputStream

class MainActivity : ComponentActivity(), Host {
    /**
     * The deck to export once the learner chose where. Saved: the answer of
     * the system's file dialog can come to a new activity, even in a new
     * process (Android killed the app while the dialog was open).
     */
    private var pendingExport: Array<String>? = null

    /** Messages from outside the composition (the sign-in redirect) for the notice bar. */
    private val notices = MutableStateFlow<Notice?>(null)

    // The answers go to the graph's screens, not to a callback of the activity that asked.
    private val openDocument = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) graph.getOrNull()?.nav?.push(Route.Import(ImportSource.Document(uri)))
    }

    private val createDocument = registerForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) { uri ->
        val export = pendingExport
        pendingExport = null
        if (uri != null && export != null) export(export[0], export[1], export[2].toBoolean(), uri)
    }

    private val graph: Result<AppGraph> get() = (application as InzaApplication).graph

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        pendingExport = savedInstanceState?.getStringArray(EXPORT)
        graph.getOrNull()?.nav?.let { nav ->
            when {
                // A new start: the deck list.
                savedInstanceState == null -> nav.reset()
                // The process was killed in the background: the saved screens.
                nav.stack.size == 1 -> savedInstanceState.getStringArrayList(ROUTES)?.let(nav::restore)
                // Else the activity was recreated in this process: the graph kept the screens.
            }
        }
        handleRedirect(intent)
        val app = application as InzaApplication
        setContent {
            // A sign-in to another account opens its database in a new graph; so does a database that opens on a later try.
            val current = app.graphs.collectAsState().value ?: return@setContent
            current.fold(
                onSuccess = { g -> key(g) { InzaApp(g, this, notices) } },
                onFailure = { Unavailable(it.toUserError(), app::reopen, app::startOver) },
            )
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        graph.getOrNull()?.let { outState.putStringArrayList(ROUTES, it.nav.save()) }
        pendingExport?.let { outState.putStringArray(EXPORT, it) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleRedirect(intent)
    }

    override fun onStart() {
        super.onStart()
        (application as InzaApplication).setForeground(true)
    }

    override fun onStop() {
        (application as InzaApplication).setForeground(false)
        super.onStop()
    }

    /** The browser's sign-in redirect (`dev.inza.app://oauth/callback`). */
    private fun handleRedirect(intent: Intent?) {
        val uri = intent?.data ?: return
        val graph = graph.getOrNull() ?: return
        if (!graph.signIn.isRedirect(uri)) return
        intent.data = null
        lifecycleScope.launch {
            notices.value = try {
                val name = graph.signIn.complete(uri)
                graph.sync.syncNow()
                Notice("Signed in as $name.")
            } catch (e: Exception) {
                Notice(e.userMessage())
            }
        }
    }

    override fun pickPackage() {
        openDocument.launch(arrayOf("application/zip", "application/x-zip-compressed", "application/octet-stream"))
    }

    override fun exportPackage(deckId: String, title: String, personal: Boolean) {
        pendingExport = arrayOf(deckId, title, personal.toString())
        createDocument.launch(exportFileName(title))
    }

    /** Writes the deck's package to [uri]; it finishes when the activity goes away. */
    private fun export(deckId: String, title: String, personal: Boolean, uri: Uri) {
        val graph = graph.getOrNull() ?: return
        val resolver = applicationContext.contentResolver
        graph.scope.launch {
            notices.value = try {
                graph.export(deckId, personal) { file ->
                    writeWhole(file, { resolver.openOutputStream(uri, "wt") ?: throw IOException("The file could not be opened.") }) {
                        resolver.delete(uri, null, null)
                    }
                }
                Notice("Exported $title.")
            } catch (e: Exception) {
                Notice("Could not export $title: ${e.userMessage()}")
            }
        }
    }

    override fun openBrowser(url: Uri) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, url).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (e: ActivityNotFoundException) {
            notices.value = Notice("No browser is installed to sign in with.")
        }
    }

    override fun setDarkBars(dark: Boolean) {
        val style = if (dark) SystemBarStyle.dark(Color.TRANSPARENT) else SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
        enableEdgeToEdge(style, style)
    }
}

/**
 * Copies [file] to a stream from [open]. When the write fails (a full disk,
 * a provider that goes away), [delete] removes the file, so no cut ZIP that
 * looks like a package stays behind.
 */
internal fun writeWhole(file: File, open: () -> OutputStream, delete: () -> Unit) {
    try {
        file.inputStream().use { from -> open().use { from.copyTo(it) } }
    } catch (e: Exception) {
        runCatching(delete)
        throw e
    }
}

/**
 * The file name the save dialog suggests for a deck: its title without
 * characters that file systems refuse (`/ \\ : * ? " < > |`, control
 * characters) or leading dots, at most 200 UTF-8 bytes. No document bounds
 * a title, and a name over 255 bytes failed the export.
 */
internal fun exportFileName(title: String): String {
    val safe = title.map { if (it in "/\\:*?\"<>|" || it.isISOControl()) '-' else it }.joinToString("").trim().trimStart('.', '-').trimEnd('.', '-', ' ')
    val name = StringBuilder()
    var bytes = 0
    var i = 0
    while (i < safe.length) {
        val cp = safe.codePointAt(i)
        val len = String(Character.toChars(cp)).toByteArray().size
        if (bytes + len > 200) break
        name.appendCodePoint(cp)
        bytes += len
        i += Character.charCount(cp)
    }
    return "${name.toString().trimEnd('.', '-', ' ').ifEmpty { "deck" }}.zip"
}

private const val ROUTES = "routes"
private const val EXPORT = "export"

/**
 * Shown when the account cannot be opened: the native core did not load, the
 * disk is full, or the database is damaged. The learner can try again (a
 * return to the app also does), and start over with an empty database when
 * it is damaged.
 */
@androidx.compose.runtime.Composable
private fun Unavailable(error: UserError, retry: () -> Unit, startOver: () -> Unit) {
    InzaTheme(isSystemInDarkTheme()) {
        val c = LocalInzaColors.current
        androidx.compose.foundation.layout.Column(Modifier.fillMaxSize().background(c.bg).safeDrawingPadding().padding(24.dp)) {
            T("Inza cannot open your account", Type.heading, c.ink)
            T(error.message, Type.small, c.againInk, Modifier.padding(top = 8.dp))
            if (error.kind == DAMAGED) {
                T(START_OVER, Type.small, c.ink2, Modifier.padding(top = 8.dp))
            }
            ButtonRow(Modifier.padding(top = 16.dp)) {
                Btn("Try again", retry)
                if (error.kind == DAMAGED) DangerBtn("Start over", "Start over with an empty account?", startOver)
            }
        }
    }
}
