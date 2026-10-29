package dev.inza.app.core

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import android.util.Base64
import dev.inza.ffi.HttpReply
import dev.inza.ffi.HttpTransport
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.put
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.security.SecureRandom

/** App settings on this device: the server and the signed-in session. */
class AppSettings(context: Context) {
    private val prefs: SharedPreferences = context.getSharedPreferences("inza", Context.MODE_PRIVATE)

    var serverUrl: String
        get() = prefs.getString("server_url", null) ?: DEFAULT_SERVER
        set(value) = prefs.edit().putString("server_url", value.trim().trimEnd('/')).apply()

    var subject: String?
        get() = prefs.getString("subject", null)
        set(value) = prefs.edit().putString("subject", value).apply()

    var token: String?
        get() = prefs.getString("token", null)
        set(value) = prefs.edit().putString("token", value).apply()

    var tokenExpiresAtMs: Long
        get() = prefs.getLong("token_expires", 0)
        set(value) = prefs.edit().putLong("token_expires", value).apply()

    /** `system`, `light`, or `dark`. */
    var theme: String
        get() = prefs.getString("theme", null) ?: "system"
        set(value) = prefs.edit().putString("theme", value).apply()

    var lastSyncMs: Long
        get() = prefs.getLong("last_sync", 0)
        set(value) = prefs.edit().putLong("last_sync", value).apply()

    fun signOut() = prefs.edit().remove("token").remove("token_expires").remove("subject").apply()

    companion object {
        /** The host machine as the Android emulator sees it, on the server's default port. */
        const val DEFAULT_SERVER = "http://10.0.2.2:8080"
    }
}

/** How the app gets a JWT for the sync server. */
interface AuthProvider {
    suspend fun signIn(settings: AppSettings, subject: String)
}

/**
 * The server's development issuer (`DEV_ISSUER=1`): mints a token for any
 * subject with `POST {server}/dev-issuer/token {"sub": "..."}`. Never
 * available on a public deployment.
 */
object DevIssuerAuth : AuthProvider {
    override suspend fun signIn(settings: AppSettings, subject: String) = withContext(Dispatchers.IO) {
        val conn = URL("${settings.serverUrl}/dev-issuer/token").openConnection() as HttpURLConnection
        try {
            conn.requestMethod = "POST"
            conn.connectTimeout = 10_000
            conn.readTimeout = 15_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.outputStream.use { it.write(buildJsonObject { put("sub", subject) }.toString().toByteArray()) }
            val code = conn.responseCode
            val body = (if (code in 200..299) conn.inputStream else conn.errorStream)?.use { it.readBytes() }?.decodeToString().orEmpty()
            if (code !in 200..299) throw IOException("Sign-in failed: HTTP $code ${body.take(200)}")
            val json = AppJson.parseToJsonElement(body).jsonObject
            settings.token = json.getValue("access_token").jsonPrimitive.content
            settings.tokenExpiresAtMs = System.currentTimeMillis() + 1000 * (json["expires_in"]?.jsonPrimitive?.long ?: 3600)
            settings.subject = subject
        } finally {
            conn.disconnect()
        }
    }
}

/**
 * The seam for WorkOS AuthKit sign-in with PKCE (ABOUT: mobile PKCE). It
 * builds the authorization request; the redirect handling and the code
 * exchange need the deployment's client ID and redirect URI, which are not
 * configured in this build.
 */
class WorkOsPkceAuth(private val authorizeUrl: String, private val clientId: String, private val redirectUri: String) {
    class Request(val url: Uri, val verifier: String, val state: String)

    fun begin(): Request {
        val random = SecureRandom()
        fun token(bytes: Int) = ByteArray(bytes).also(random::nextBytes).let {
            Base64.encodeToString(it, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)
        }
        val verifier = token(32)
        val challenge = Base64.encodeToString(
            MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray()),
            Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP,
        )
        val state = token(16)
        val url = Uri.parse(authorizeUrl).buildUpon()
            .appendQueryParameter("response_type", "code")
            .appendQueryParameter("client_id", clientId)
            .appendQueryParameter("redirect_uri", redirectUri)
            .appendQueryParameter("code_challenge", challenge)
            .appendQueryParameter("code_challenge_method", "S256")
            .appendQueryParameter("state", state)
            .build()
        return Request(url, verifier, state)
    }

    companion object {
        /** Not configured: the WorkOS client ID and redirect URI come with the deployment. */
        val configured: WorkOsPkceAuth? = null
    }
}

/**
 * The core's HTTP callback over HttpURLConnection: one blocking request to
 * the sync server with the bearer token. The core does all sync encoding.
 */
class UrlConnectionTransport(private val baseUrl: String, private val token: String?) : HttpTransport {
    override fun request(method: String, path: String, contentType: String?, range: String?, body: ByteArray): HttpReply {
        val conn = try {
            URL(baseUrl + path).openConnection() as HttpURLConnection
        } catch (e: Exception) {
            return failure(e)
        }
        return try {
            conn.requestMethod = method
            conn.connectTimeout = 15_000
            conn.readTimeout = 60_000
            conn.instanceFollowRedirects = true
            token?.let { conn.setRequestProperty("Authorization", "Bearer $it") }
            range?.let { conn.setRequestProperty("Range", it) }
            if (method == "POST") {
                conn.doOutput = true
                conn.setRequestProperty("Content-Type", contentType ?: "application/octet-stream")
                conn.setFixedLengthStreamingMode(body.size)
                conn.outputStream.use { it.write(body) }
            }
            val status = conn.responseCode
            val stream = if (status >= 400) conn.errorStream else conn.inputStream
            val bytes = stream?.use { it.readBytes() } ?: ByteArray(0)
            val retryAfter = conn.getHeaderField("Retry-After")?.trim()?.toLongOrNull()?.let { it * 1000 }
            HttpReply(
                status = status.toUShort(),
                contentType = conn.contentType.orEmpty(),
                body = bytes,
                retryAfterMs = retryAfter?.toULong(),
                error = null,
            )
        } catch (e: Exception) {
            failure(e)
        } finally {
            conn.disconnect()
        }
    }

    private fun failure(e: Exception) = HttpReply(0u, "", ByteArray(0), null, e.message ?: e.javaClass.simpleName)
}

/** A short status line for the last sync. */
fun SyncResult.describe(): String = when {
    blocked -> "Update Inza to sync: the server has newer changes."
    backoff -> "The server asked to retry later."
    done && unacked == 0 -> "Up to date."
    else -> "$unacked changes waiting for the server."
}
