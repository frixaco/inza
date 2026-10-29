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
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.MediaType.Companion.toMediaTypeOrNull
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.util.concurrent.TimeUnit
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

/** One OkHttp client for the whole app: thread-safe, with a shared connection pool. */
val SharedHttp: OkHttpClient = OkHttpClient.Builder()
    .connectTimeout(15, TimeUnit.SECONDS)
    .readTimeout(60, TimeUnit.SECONDS)
    .writeTimeout(60, TimeUnit.SECONDS)
    .build()

/**
 * The core's HTTP callback over OkHttp. A `path` on the sync server gets
 * the base URL and the bearer token. An absolute `http(s)://` path is a
 * presigned object-store URL (SYNC §10): sent unchanged, without the token;
 * a `PUT` uploads the body with no Content-Type. The core calls media
 * transfers from up to 6 threads at once; this class keeps no mutable
 * state and OkHttp is thread-safe.
 */
class OkHttpTransport(private val baseUrl: String, private val token: String?) : HttpTransport {
    override fun request(method: String, path: String, contentType: String?, range: String?, body: ByteArray): HttpReply {
        val absolute = path.startsWith("https://") || path.startsWith("http://")
        val request = try {
            val builder = Request.Builder().url(if (absolute) path else baseUrl + path)
            if (!absolute) token?.let { builder.header("Authorization", "Bearer $it") }
            range?.let { builder.header("Range", it) }
            when (method) {
                "GET" -> builder.get()
                "POST" -> builder.post(body.toRequestBody(contentType?.toMediaTypeOrNull()))
                // A presigned upload: the signature does not cover a Content-Type, so send none.
                "PUT" -> builder.put(body.toRequestBody(null))
                else -> return failure("unsupported method $method")
            }
            builder.build()
        } catch (e: IllegalArgumentException) {
            return failure(e.message ?: "invalid URL")
        }
        return try {
            SharedHttp.newCall(request).execute().use { r ->
                HttpReply(
                    status = r.code.toUShort(),
                    contentType = r.header("Content-Type").orEmpty(),
                    body = r.body?.bytes() ?: ByteArray(0),
                    retryAfterMs = r.header("Retry-After")?.trim()?.toLongOrNull()?.let { (it * 1000).toULong() },
                    error = null,
                )
            }
        } catch (e: IOException) {
            failure(e.message ?: e.javaClass.simpleName)
        }
    }

    private fun failure(message: String) = HttpReply(0u, "", ByteArray(0), null, message)
}

/** A short status line for the last sync. */
fun SyncResult.describe(): String = when {
    blocked -> "Update Inza to sync: the server has newer changes."
    backoff -> "The server asked to retry later."
    done && unacked == 0 -> "Up to date."
    else -> "$unacked changes waiting for the server."
}
