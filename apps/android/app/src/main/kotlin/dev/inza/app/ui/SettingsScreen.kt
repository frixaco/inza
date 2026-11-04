package dev.inza.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.inza.app.BuildConfig
import dev.inza.app.account.SignIn
import dev.inza.app.account.ThemeChoice
import dev.inza.app.core.UserError
import dev.inza.app.core.UserSettingsView
import dev.inza.app.core.toUserError
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Field
import dev.inza.app.ui.components.NumberField
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.SectionHeading
import dev.inza.app.ui.components.Segmented
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.util.TimeZone

@Composable
fun SettingsScreen(ctx: ScreenContext) {
    val c = LocalInzaColors.current
    val graph = ctx.graph
    val scope = rememberCoroutineScope()
    val session by graph.account.session.collectAsState()
    val sync by graph.sync.status.collectAsState()
    val theme by graph.account.theme.collectAsState()
    val loaded by graph.core.observe { userSettings() to mediaStatus() }
    var error by remember { mutableStateOf<UserError?>(null) }
    var busy by remember { mutableStateOf(false) }

    /** Runs a sign-in step alone; its result goes to the notice bar, a failure under the sync panel. */
    fun work(block: suspend () -> String?) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                block()?.let(ctx::notify)
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            } finally {
                busy = false
            }
        }
    }

    fun saveSettings(view: UserSettingsView) {
        scope.launch {
            try {
                graph.core.setUserSettings(view)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            }
        }
    }

    Screen("Settings", ctx.nav::pop, "settings") {
        Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState())) {
            Centered {
                SectionHeading("Sync", "Your decks and progress on every device.")
                Panel {
                    val s = session
                    if (s != null) {
                        SettingRow("Signed in as ${s.account}", graph.account.server.collectAsState().value) {
                            Btn("Sign out", { graph.account.signOut(); ctx.notify("Signed out. Your decks stay on this device.") }, size = BtnSize.Sm)
                        }
                        Divider()
                        val line = syncLine(sync, signedIn = true, System.currentTimeMillis())
                        SettingRow("Sync", line?.text ?: "Not synced yet.", hintColor = if (line?.warn == true) c.hardInk else null) {
                            Btn(if (sync.running) "Syncing…" else "Sync now", graph.sync::syncNow, size = BtnSize.Sm, enabled = !sync.running)
                        }
                    } else {
                        SignInForm(ctx, busy, ::work)
                    }
                }
                error?.let { ErrorText(it, Modifier.padding(top = 8.dp)) }

                val media = loaded.value?.second
                if (media != null) {
                    SectionHeading("Media", "Pictures and sound download when a card needs them, and ahead of time on Wi-Fi.")
                    Panel {
                        SettingRow("On this device", "${count(media.local, "file")} · ${number(media.pendingUpload)} waiting to upload")
                        Divider()
                        SettingRow(
                            "Not downloaded",
                            if (media.missing == 0) "Every file your cards use is here." else "${count(media.missing, "file")}, ${number(media.missingDueSoon)} for cards due soon.",
                        )
                    }
                }

                val view = loaded.value?.first
                if (view != null) {
                    val s = view.settings
                    SectionHeading("Study", "For every deck. Each deck's own options are on its menu.")
                    Panel {
                        SettingRow("Typed answers", "Type the answer on cards that ask for it.") {
                            Switch(view.typedAnswers, { saveSettings(view.copy(typedAnswers = it)) }, "Typed answers")
                        }
                        Divider()
                        SettingRow("Next day starts at", "Cards due “today” and burying use this hour. Default 4.") {
                            NumberField(s.dayStartHour, { v -> saveSettings(view.copy(settings = s.copy(dayStartHour = v!!))) }, 0..23, ":00", "Day start hour")
                        }
                        Divider()
                        SettingRow("Time zone", s.timezone) {
                            val here = TimeZone.getDefault().id
                            if (here != s.timezone) Btn("Use $here", { saveSettings(view.copy(settings = s.copy(timezone = here))) }, size = BtnSize.Sm)
                        }
                        Divider()
                        SettingRow("Learn ahead", "Show learning cards this early when nothing else is due.") {
                            NumberField(s.learnAheadMins, { v -> saveSettings(view.copy(settings = s.copy(learnAheadMins = v!!))) }, 0..1_440, "min", "Learn ahead minutes")
                        }
                        Divider()
                        SettingRow("New cards, all decks", "A limit across all decks; empty for none.") {
                            NumberField(s.newPerDay, { v -> saveSettings(view.copy(settings = s.copy(newPerDay = v))) }, 0..9_999, "/ day", "New cards per day for all decks", allowEmpty = true)
                        }
                        Divider()
                        SettingRow("Reviews, all decks", "A limit across all decks; empty for none.") {
                            NumberField(s.reviewsPerDay, { v -> saveSettings(view.copy(settings = s.copy(reviewsPerDay = v))) }, 0..99_999, "/ day", "Reviews per day for all decks", allowEmpty = true)
                        }
                        Divider()
                        SettingRow("Spread reviews", "Moves reviews by a day or so to even out busy days.") {
                            Switch(s.loadBalancing, { saveSettings(view.copy(settings = s.copy(loadBalancing = it))) }, "Spread reviews")
                        }
                    }
                }

                SectionHeading("Appearance")
                Panel {
                    SettingRow("Theme") {
                        Segmented(
                            listOf(ThemeChoice.System to "System", ThemeChoice.Light to "Light", ThemeChoice.Dark to "Dark"),
                            theme,
                            graph.account::setTheme,
                        )
                    }
                }

                if (BuildConfig.DEBUG) {
                    SectionHeading("Development")
                    Panel {
                        SettingRow("Card fixtures", "Every test card of the shared renderer set, front and back.") {
                            Btn("Open", { ctx.nav.push(Route.Gallery) }, size = BtnSize.Sm)
                        }
                    }
                }
                Spacer(Modifier.height(16.dp))
                T("Inza ${BuildConfig.VERSION_NAME}", Type.meta, c.ink3)
                Spacer(Modifier.height(48.dp))
            }
        }
    }
}

/** The server address and how to sign in to it, found from the server. */
@Composable
private fun SignInForm(ctx: ScreenContext, busy: Boolean, work: (suspend () -> String?) -> Unit) {
    val c = LocalInzaColors.current
    val graph = ctx.graph
    val saved by graph.account.server.collectAsState()
    var server by remember { mutableStateOf(saved) }
    var name by remember { mutableStateOf("") }
    var provider by remember { mutableStateOf<Result<SignIn.Provider>?>(null) }
    LaunchedEffect(saved) {
        provider = null
        provider = runCatching { graph.signIn.provider() }
    }
    Column(Modifier.padding(vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        T("Server", Type.legend, c.ink3)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Field(server, { server = it }, "https://inza.example.com", Modifier.weight(1f), mono = true, keyboardType = KeyboardType.Uri)
            if (server.trim().trimEnd('/') != saved) {
                Btn("Use", { work { server = graph.account.setServerUrl(server).getOrThrow(); null } }, size = BtnSize.Md)
            }
        }
        val p = provider
        val found = p?.getOrNull()
        when {
            p == null -> T("Looking up the server…", Type.small, c.ink3)
            found == null -> p.exceptionOrNull()?.let { ErrorText(it.toUserError()) }
            found is SignIn.Provider.Dev -> {
                T("This server signs in by account name only. Use it for development, never on a public server.", Type.small, c.ink3)
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Field(name, { name = it }, "Account name", Modifier.weight(1f))
                    Btn("Sign in", { work { signIn(ctx, name.trim()) } }, kind = BtnKind.Solid, enabled = name.isNotBlank() && !busy)
                }
            }
            found is SignIn.Provider.Browser -> {
                T("Signs in with ${found.issuer.removePrefix("https://")} in the browser.", Type.small, c.ink3)
                Btn("Sign in", { work { signIn(ctx, "") } }, Modifier.fillMaxWidth(), kind = BtnKind.Solid, enabled = !busy)
            }
        }
    }
}

private suspend fun signIn(ctx: ScreenContext, name: String): String? = when (val started = ctx.graph.signIn.begin(name)) {
    is SignIn.Started.Done -> {
        ctx.graph.sync.syncNow()
        "Signed in as ${started.account}."
    }
    is SignIn.Started.OpenBrowser -> {
        ctx.host.openBrowser(started.url)
        "Finish signing in in the browser."
    }
}
