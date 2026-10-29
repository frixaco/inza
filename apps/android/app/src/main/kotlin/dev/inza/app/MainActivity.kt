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
import dev.inza.app.core.userMessage
import dev.inza.app.ui.Host
import dev.inza.app.ui.InzaApp
import dev.inza.app.ui.Notice
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.InzaTheme
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity(), Host {
    private var onPicked: ((Uri) -> Unit)? = null
    private var onCreated: ((Uri) -> Unit)? = null

    /** Messages from outside the composition (the sign-in redirect) for the notice bar. */
    private val notices = MutableStateFlow<Notice?>(null)

    private val openDocument = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri?.let { onPicked?.invoke(it) }
        onPicked = null
    }

    private val createDocument = registerForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) { uri ->
        uri?.let { onCreated?.invoke(it) }
        onCreated = null
    }

    private val graph: Result<AppGraph> get() = (application as InzaApplication).graph

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val graph = this.graph.getOrElse { e ->
            setContent { Unavailable(e.userMessage()) }
            return
        }
        val nav = graph.nav
        when {
            // A new start: the deck list.
            savedInstanceState == null -> nav.reset()
            // The process was killed in the background: the saved screens.
            nav.stack.size == 1 -> savedInstanceState.getStringArrayList(ROUTES)?.let(nav::restore)
            // Else the activity was recreated in this process: the graph kept the screens.
        }
        handleRedirect(intent)
        val app = application as InzaApplication
        setContent {
            // A sign-in to another account opens its database in a new graph.
            val current = app.graphs.collectAsState().value ?: return@setContent
            current.fold(
                onSuccess = { g -> key(g) { InzaApp(g, this, fixtures = { loadAssetFixtures(assets) }, nav = g.nav, notices = notices) } },
                onFailure = { Unavailable(it.userMessage()) },
            )
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        graph.getOrNull()?.let { outState.putStringArrayList(ROUTES, it.nav.save()) }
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

    override fun pickPackage(onPicked: (Uri) -> Unit) {
        this.onPicked = onPicked
        openDocument.launch(arrayOf("application/zip", "application/x-zip-compressed", "application/octet-stream"))
    }

    override fun createDocument(name: String, mime: String, onChosen: (Uri) -> Unit) {
        onCreated = onChosen
        createDocument.launch(name)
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

private const val ROUTES = "routes"

/** Shown when the account cannot be opened: the native core did not load, or the database is broken. */
@androidx.compose.runtime.Composable
private fun Unavailable(message: String) {
    InzaTheme(isSystemInDarkTheme()) {
        val c = LocalInzaColors.current
        androidx.compose.foundation.layout.Column(Modifier.fillMaxSize().background(c.bg).safeDrawingPadding().padding(24.dp)) {
            T("Inza cannot open your account", Type.heading, c.ink)
            T(message, Type.small, c.againInk, Modifier.padding(top = 8.dp))
        }
    }
}
