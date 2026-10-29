package dev.inza.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.inza.app.core.DevIssuerAuth
import dev.inza.app.core.MediaStatus
import dev.inza.app.core.WorkOsPkceAuth
import dev.inza.app.core.userMessage
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.launch
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.jsonPrimitive

@Composable
fun SettingsScreen(services: Services, onBack: () -> Unit, onGallery: () -> Unit, onTheme: (String) -> Unit) {
    val c = LocalInzaColors.current
    val settings = services.settings
    val scope = rememberCoroutineScope()
    var server by remember { mutableStateOf(settings.serverUrl) }
    var subject by remember { mutableStateOf(settings.subject ?: "") }
    var signedIn by remember { mutableStateOf(settings.subject?.takeIf { settings.token != null }) }
    var status by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var typed by remember { mutableStateOf<Boolean?>(null) }
    var theme by remember { mutableStateOf(settings.theme) }
    var mediaStatus by remember { mutableStateOf<MediaStatus?>(null) }
    LaunchedEffect(Unit) {
        mediaStatus = runCatching { services.core.mediaStatus() }.getOrNull()
        typed = runCatching { services.core.userSettings()["typed_answers"]?.jsonPrimitive?.booleanOrNull }.getOrNull()
    }
    fun work(block: suspend () -> String) {
        if (busy) return
        scope.launch {
            busy = true
            status = try {
                block()
            } catch (e: Exception) {
                e.userMessage()
            }
            busy = false
        }
    }
    Column(Modifier.fillMaxSize().testTag("settings")) {
        TopBar("Settings", onBack)
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Centered {
                Heading("Sync")
                Panel {
                    Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        T("Server", Type.legend, c.ink3)
                        Field(
                            server,
                            { server = it; settings.serverUrl = it },
                            "https://…",
                            Modifier.fillMaxWidth(),
                            mono = true,
                            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        )
                        T("The emulator reaches this computer at 10.0.2.2.", Type.small, c.ink3)
                    }
                    Divider()
                    if (signedIn != null) {
                        SettingRow("Signed in", signedIn) {
                            Btn("Sign out", { settings.signOut(); signedIn = null; status = "Signed out." }, size = BtnSize.Sm)
                        }
                        Divider()
                        SettingRow("Sync now", status ?: "Changes sync in one round trip.") {
                            Btn(if (busy) "Syncing…" else "Sync", {
                                work {
                                    services.syncNow().also { mediaStatus = runCatching { services.core.mediaStatus() }.getOrNull() }
                                }
                            }, kind = BtnKind.Solid, size = BtnSize.Sm, enabled = !busy)
                        }
                    } else {
                        Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            T("Development sign-in", Type.legend, c.ink3)
                            T("Mints a token from the server's dev issuer (DEV_ISSUER=1). Never on a public server.", Type.small, c.ink3)
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Field(subject, { subject = it }, "Account subject, e.g. dev-user", Modifier.weight(1f))
                                Btn("Sign in", {
                                    work {
                                        DevIssuerAuth.signIn(settings, subject.trim())
                                        signedIn = settings.subject
                                        val status = services.syncNow()
                                        mediaStatus = runCatching { services.core.mediaStatus() }.getOrNull()
                                        "Signed in. $status"
                                    }
                                }, kind = BtnKind.Solid, enabled = subject.isNotBlank() && !busy)
                            }
                            status?.let { T(it, Type.small, c.ink2) }
                        }
                        Divider()
                        SettingRow("Sign in with WorkOS", "Needs this deployment's WorkOS client ID.") {
                            Btn("Sign in", { WorkOsPkceAuth.configured?.begin() }, size = BtnSize.Sm, enabled = WorkOsPkceAuth.configured != null)
                        }
                    }
                }

                Heading("Media")
                Panel {
                    val m = mediaStatus
                    SettingRow(
                        "On this device",
                        if (m == null) "…" else "${m.local} files · ${m.pendingUpload} waiting to upload",
                    )
                    Divider()
                    SettingRow(
                        "Not downloaded",
                        when {
                            m == null -> "…"
                            m.missing == 0 -> "Every file your cards use is on this device."
                            else -> "${m.missing} files, ${m.missingDueSoon} for cards due this week. Downloaded on Wi-Fi after a sync, or when a card shows them."
                        },
                    )
                }

                Heading("Study")
                Panel {
                    SettingRow("Typed answers", "Type the answer on cards that ask for it.") {
                        val on = typed
                        if (on != null) Switch(on, { next ->
                            typed = next
                            scope.launch { runCatching { services.core.setTypedAnswers(next) }.onFailure { status = it.userMessage(); typed = !next } }
                        }, "Typed answers")
                    }
                }

                Heading("Appearance")
                Panel {
                    SettingRow("Theme", null) {
                        for ((value, label) in listOf("system" to "System", "light" to "Light", "dark" to "Dark")) {
                            Btn(label, { theme = value; settings.theme = value; onTheme(value) }, size = BtnSize.Sm, selected = theme == value)
                        }
                    }
                }

                Heading("Developer")
                Panel {
                    SettingRow("Card fixtures", "Every test card of the shared renderer set, front and back.") {
                        Btn("Open", onGallery, size = BtnSize.Sm)
                    }
                }
                Spacer(Modifier.height(32.dp))
            }
        }
    }
}

@Composable
private fun Heading(text: String) {
    Spacer(Modifier.height(24.dp))
    T(text, Type.heading, LocalInzaColors.current.ink)
    Spacer(Modifier.height(8.dp))
}
