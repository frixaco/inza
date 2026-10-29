package dev.inza.app

import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.BasicText
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.inza.app.core.AppSettings
import dev.inza.app.core.Core
import dev.inza.app.core.userMessage
import dev.inza.app.ui.InzaApp
import dev.inza.app.ui.Services
import dev.inza.cardview.theme.InzaColors

class MainActivity : ComponentActivity() {
    private var onPicked: ((Uri) -> Unit)? = null

    /** The system file picker (SAF) for deck packages. */
    private val pickZip = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) onPicked?.invoke(uri)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val services = try {
            Services(this, Core.open(this), AppSettings(this))
        } catch (e: Throwable) {
            // The native core failed to load or open the database.
            val message = e.userMessage()
            setContent {
                BasicText(
                    "Inza could not open your account: $message",
                    Modifier.fillMaxSize().background(InzaColors.Light.bg).padding(24.dp),
                )
            }
            return
        }
        setContent {
            InzaApp(
                services,
                dark = isSystemInDarkTheme(),
                fixtures = { loadAssetFixtures(assets) },
                pickZip = { callback ->
                    onPicked = callback
                    pickZip.launch(arrayOf("application/zip", "application/x-zip-compressed", "application/octet-stream"))
                },
            )
        }
    }
}
