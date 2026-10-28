package dev.inza.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val fixtures = loadAssetFixtures(assets)
        setContent {
            val system = isSystemInDarkTheme()
            var dark by rememberSaveable { mutableStateOf(system) }
            FixtureGallery(remember { fixtures }, dark, onToggleTheme = { dark = !dark })
        }
    }
}
