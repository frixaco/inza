package dev.inza.app.account

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.net.URI

/** The signed-in account: who, and until when the access token is good. */
data class Session(val account: String, val expiresAtMs: Long?)

enum class ThemeChoice { System, Light, Dark }

/**
 * What this device remembers outside the account database: the sync server,
 * the sign-in, and the theme. Tokens are encrypted with [secrets] ([SecretBox] on a device).
 */
class Account(context: Context, private val secrets: Secrets = SecretBox) {
    private val prefs: SharedPreferences = context.getSharedPreferences("inza", Context.MODE_PRIVATE)

    private val sessionFlow = MutableStateFlow(loadSession())
    val session: StateFlow<Session?> = sessionFlow.asStateFlow()

    private val themeFlow = MutableStateFlow(
        runCatching { ThemeChoice.valueOf(prefs.getString(THEME, null) ?: "") }.getOrDefault(ThemeChoice.System),
    )
    val theme: StateFlow<ThemeChoice> = themeFlow.asStateFlow()

    private val serverFlow = MutableStateFlow(prefs.getString(SERVER, null) ?: DEFAULT_SERVER)

    /** The sync server's address, without a trailing slash. */
    val server: StateFlow<String> = serverFlow.asStateFlow()
    val serverUrl: String get() = serverFlow.value

    /** Sets the sync server after checking that it is an absolute http(s) URL. Signs out of the old one. */
    fun setServerUrl(value: String): Result<String> {
        val url = value.trim().trimEnd('/')
        val uri = runCatching { URI(url) }.getOrNull()
        if (uri == null || uri.scheme !in setOf("https", "http") || uri.host.isNullOrEmpty()) {
            return Result.failure(IllegalArgumentException("Enter the server's address, such as https://inza.example.com."))
        }
        if (url != serverUrl) {
            signOut()
            prefs.edit { putString(SERVER, url) }
            serverFlow.value = url
        }
        return Result.success(url)
    }

    /** When a sync last reached the server. */
    var lastSyncedMs: Long?
        get() = prefs.getLong(LAST_SYNC, 0).takeIf { it > 0 }
        set(value) = prefs.edit { if (value == null) remove(LAST_SYNC) else putLong(LAST_SYNC, value) }

    fun setTheme(choice: ThemeChoice) {
        prefs.edit { putString(THEME, choice.name) }
        themeFlow.value = choice
    }

    internal val accessToken: String? get() = prefs.getString(ACCESS, null)?.let(secrets::open)
    internal val refreshToken: String? get() = prefs.getString(REFRESH, null)?.let(secrets::open)
    internal val tokenEndpoint: String? get() = prefs.getString(TOKEN_ENDPOINT, null)

    /** True when the access token runs out within a minute. */
    internal val tokenExpired: Boolean
        get() = session.value?.expiresAtMs?.let { it < System.currentTimeMillis() + 60_000 } ?: false

    /** Stores a token response (`access_token`, `expires_in`, `refresh_token`). */
    internal fun storeTokens(tokens: Tokens, account: String?, tokenEndpoint: String?) {
        val expires = tokens.expiresInSecs?.let { System.currentTimeMillis() + it * 1000 }
        prefs.edit {
            putString(ACCESS, secrets.seal(tokens.accessToken))
            tokens.refreshToken?.let { putString(REFRESH, secrets.seal(it)) }
            if (tokenEndpoint != null) putString(TOKEN_ENDPOINT, tokenEndpoint)
            if (expires != null) putLong(EXPIRES, expires) else remove(EXPIRES)
            account?.let { putString(ACCOUNT, it) }
        }
        sessionFlow.value = loadSession()
    }

    internal fun setAccountName(name: String) {
        prefs.edit { putString(ACCOUNT, name) }
        sessionFlow.value = loadSession()
    }

    fun signOut() {
        prefs.edit {
            remove(ACCESS)
            remove(REFRESH)
            remove(EXPIRES)
            remove(TOKEN_ENDPOINT)
            remove(ACCOUNT)
        }
        sessionFlow.value = null
    }

    /** The PKCE request waiting for the browser's redirect; kept here in case the process dies meanwhile. */
    internal var pendingSignIn: String?
        get() = prefs.getString(PENDING, null)?.let(secrets::open)
        set(value) = prefs.edit { if (value == null) remove(PENDING) else putString(PENDING, secrets.seal(value)) }

    private fun loadSession(): Session? {
        val account = prefs.getString(ACCOUNT, null) ?: return null
        if (prefs.getString(ACCESS, null)?.let(secrets::open) == null) return null
        return Session(account, prefs.getLong(EXPIRES, 0).takeIf { it > 0 })
    }

    private inline fun SharedPreferences.edit(block: SharedPreferences.Editor.() -> Unit) = edit().apply(block).apply()

    private companion object {
        /** The host machine as the Android emulator sees it, on the server's default port. */
        const val DEFAULT_SERVER = "http://10.0.2.2:8080"
        const val SERVER = "server_url"
        const val THEME = "theme"
        const val ACCESS = "access_token"
        const val REFRESH = "refresh_token"
        const val EXPIRES = "token_expires"
        const val TOKEN_ENDPOINT = "token_endpoint"
        const val ACCOUNT = "account"
        const val PENDING = "pending_sign_in"
        const val LAST_SYNC = "last_sync"
    }
}
