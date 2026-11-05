package dev.inza.app.account

import android.content.Context
import android.content.SharedPreferences
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import dev.inza.app.core.AppJson
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.serializer
import java.net.URI
import java.security.MessageDigest

/** The signed-in account: who, and until when the access token is good. */
data class Session(val account: String, val expiresAtMs: Long?)

enum class ThemeChoice { System, Light, Dark }

/**
 * What this device remembers outside the account database: the sync server,
 * the sign-in, and the theme. Tokens are encrypted with [secrets] ([SecretBox] on a device).
 */
class Account(context: Context, private val secrets: Secrets = SecretBox) {
    private val prefs: SharedPreferences = context.getSharedPreferences("inza", Context.MODE_PRIVATE)

    /**
     * The secrets this process stored, in the clear. The Keystore can refuse
     * to seal a value (or to open it again), and a renewal's refresh token
     * replaces the old one, which then no longer works: kept here, a renewed
     * sign-in stays good until the app quits.
     */
    private val stored = HashMap<String, String>()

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

    /**
     * Sets the sync server after checking that it is an absolute https URL,
     * or http on this device or the emulator's host (the hosts that
     * network_security_config.xml lets through). Signs out of the old one.
     */
    fun setServerUrl(value: String): Result<String> {
        val url = value.trim().trimEnd('/')
        val uri = runCatching { URI(url) }.getOrNull()
        if (uri == null || uri.scheme !in setOf("https", "http") || uri.host.isNullOrEmpty()) {
            return Result.failure(IllegalArgumentException("Enter the server's address, such as https://inza.example.com."))
        }
        // The sign-in and every sync send the tokens: in the clear only to this machine.
        if (uri.scheme == "http" && uri.host !in CLEARTEXT_HOSTS) {
            return Result.failure(IllegalArgumentException("Use https:// for this server. Inza sends your sign-in only over an encrypted connection."))
        }
        if (url != serverUrl) {
            signOut()
            prefs.edit { putString(SERVER, url) }
            serverFlow.value = url
        }
        return Result.success(url)
    }

    /** When a sync of [database] last reached the server. */
    fun lastSyncedMs(database: String): Long? = prefs.getLong("$LAST_SYNC:$database", 0).takeIf { it > 0 }

    fun setLastSyncedMs(database: String, ms: Long) = prefs.edit { putLong("$LAST_SYNC:$database", ms) }

    /**
     * The database file for the signed-in account; signed out, the one used
     * last. Each account has its own, as on the web: the first account to
     * sign in keeps the database that was there (with what was made signed
     * out), and every other account starts its own. One database never
     * syncs with two accounts.
     */
    fun databaseName(): String {
        val s = session.value ?: return prefs.getString(LAST_DATABASE, null) ?: FIRST_DATABASE
        val map = AppJson.decodeFromString(MapSerializer(String.serializer(), String.serializer()), prefs.getString(DATABASES, null) ?: "{}").toMutableMap()
        val name = map.getOrPut(s.account) {
            if (FIRST_DATABASE !in map.values) {
                FIRST_DATABASE
            } else {
                val hash = MessageDigest.getInstance("SHA-256").digest(s.account.toByteArray()).take(4).joinToString("") { "%02x".format(it) }
                "account-${s.account.replace(Regex("[^A-Za-z0-9_-]"), "_").take(40)}-$hash.sqlite"
            }
        }
        prefs.edit {
            putString(DATABASES, AppJson.encodeToString(MapSerializer(String.serializer(), String.serializer()), map))
            putString(LAST_DATABASE, name)
        }
        return name
    }

    fun setTheme(choice: ThemeChoice) {
        prefs.edit { putString(THEME, choice.name) }
        themeFlow.value = choice
    }

    private fun secret(key: String): String? = synchronized(stored) { stored[key] } ?: prefs.getString(key, null)?.let(secrets::open)

    /** Seals [value] for [key]; a value the Keystore refuses to seal stays only in memory, and the old one goes. */
    private fun SharedPreferences.Editor.putSecret(key: String, value: String) {
        synchronized(stored) { stored[key] = value }
        runCatching { secrets.seal(value) }.fold({ putString(key, it) }, { remove(key) })
    }

    private fun SharedPreferences.Editor.removeSecret(key: String) {
        synchronized(stored) { stored.remove(key) }
        remove(key)
    }

    internal val accessToken: String? get() = secret(ACCESS)
    internal val refreshToken: String? get() = secret(REFRESH)
    internal val tokenEndpoint: String? get() = prefs.getString(TOKEN_ENDPOINT, null)

    /** True when the access token runs out within a minute. */
    internal val tokenExpired: Boolean
        get() = session.value?.expiresAtMs?.let { it < System.currentTimeMillis() + 60_000 } ?: false

    /** Stores a token response (`access_token`, `expires_in`, `refresh_token`). */
    internal fun storeTokens(tokens: Tokens, account: String?, tokenEndpoint: String?) {
        val expires = tokens.expiresInSecs?.let { System.currentTimeMillis() + it * 1000 }
        prefs.edit {
            putSecret(ACCESS, tokens.accessToken)
            tokens.refreshToken?.let { putSecret(REFRESH, it) }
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
            removeSecret(ACCESS)
            removeSecret(REFRESH)
            remove(EXPIRES)
            remove(TOKEN_ENDPOINT)
            remove(ACCOUNT)
        }
        sessionFlow.value = null
    }

    /** The PKCE request waiting for the browser's redirect; kept here in case the process dies meanwhile. */
    internal var pendingSignIn: String?
        get() = secret(PENDING)
        set(value) = prefs.edit { if (value == null) removeSecret(PENDING) else putSecret(PENDING, value) }

    private fun loadSession(): Session? {
        val account = prefs.getString(ACCOUNT, null) ?: return null
        if (secret(ACCESS) == null) return null
        return Session(account, prefs.getLong(EXPIRES, 0).takeIf { it > 0 })
    }

    private inline fun SharedPreferences.edit(block: SharedPreferences.Editor.() -> Unit) = edit().apply(block).apply()

    private companion object {
        /** The host machine as the Android emulator sees it, on the server's default port. */
        const val DEFAULT_SERVER = "http://10.0.2.2:8080"

        /** The hosts reached over http, as in network_security_config.xml. */
        val CLEARTEXT_HOSTS = setOf("10.0.2.2", "localhost", "127.0.0.1")
        const val SERVER = "server_url"
        const val THEME = "theme"
        const val ACCESS = "access_token"
        const val REFRESH = "refresh_token"
        const val EXPIRES = "token_expires"
        const val TOKEN_ENDPOINT = "token_endpoint"
        const val ACCOUNT = "account"
        const val PENDING = "pending_sign_in"
        const val LAST_SYNC = "last_sync"
        const val DATABASES = "databases"
        const val LAST_DATABASE = "last_database"

        /** The database of installs from before there was one per account. */
        const val FIRST_DATABASE = "inza.sqlite"
    }
}
