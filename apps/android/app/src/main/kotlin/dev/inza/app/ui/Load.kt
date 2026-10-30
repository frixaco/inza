package dev.inza.app.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import dev.inza.app.core.Core
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import kotlinx.coroutines.CancellationException

/** Data a screen loads from the core: the last good value, and the error of the last load. */
data class Loaded<T>(val value: T?, val error: UserError?) {
    val loading: Boolean get() = value == null && error == null
}

/**
 * Loads with [load] now, again when one of [keys] changes, and again after
 * every change to the account ([Core.changes]: local writes and syncs). The
 * last value stays on screen while the next one loads.
 */
@Composable
fun <T> Core.observe(vararg keys: Any?, load: suspend Core.() -> T): State<Loaded<T>> {
    val revision by changes.collectAsState()
    val state = remember(*keys) { mutableStateOf(Loaded<T>(null, null)) }
    LaunchedEffect(revision, *keys) {
        state.value = try {
            Loaded(load(), null)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            Loaded(state.value.value, e.toUserError())
        }
    }
    return state
}

/** What a screen shows until its data loads: the error of the load, or [loading] while it runs. */
@Composable
fun LoadPlaceholder(loaded: Loaded<*>, loading: String = "Loading…") {
    val error = loaded.error
    if (error != null) Centered { ErrorText(error) } else EmptyState(loading)
}
