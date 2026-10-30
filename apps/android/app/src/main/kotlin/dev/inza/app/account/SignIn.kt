package dev.inza.app.account

import android.net.Uri
import android.util.Base64
import dev.inza.app.core.AppJson
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.FormBody
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.security.MessageDigest
import java.security.SecureRandom

/** An OAuth token response. */
@Serializable
data class Tokens(
    @SerialName("access_token") val accessToken: String,
    @SerialName("expires_in") val expiresInSecs: Long? = null,
    @SerialName("refresh_token") val refreshToken: String? = null,
)

class SignInException(message: String) : IOException(message)

/**
 * Sign-in to the sync server's identity provider, found the way the
 * desktop app and CLI find it: the server's protected resource metadata
 * names the authorization server.
 *
 * - The server's development issuer mints a token for any account name.
 * - Any other issuer (WorkOS AuthKit, or an OIDC provider when self-hosting)
 *   uses the authorization code flow with PKCE in the browser, with the
 *   redirect `dev.inza.app://oauth/callback`. It needs the deployment's
 *   OAuth client ID ([clientId], the `inza.clientId` Gradle property).
 */
class SignIn(private val account: Account, private val http: OkHttpClient, private val clientId: String) {
    sealed interface Started {
        data class Done(val account: String) : Started
        data class OpenBrowser(val url: Uri) : Started
    }

    @Serializable
    private data class Pending(
        val verifier: String,
        val state: String,
        @SerialName("token_endpoint") val tokenEndpoint: String,
        val server: String,
    )

    private val refresh = Mutex()

    /** How the server's accounts sign in. */
    sealed interface Provider {
        /** The server's development issuer: any account name, no password. */
        data class Dev(val issuer: String) : Provider

        /** A real identity provider, in the browser. */
        data class Browser(val issuer: String) : Provider
    }

    /** Finds the server's identity provider from its protected resource metadata. */
    suspend fun provider(): Provider = withContext(Dispatchers.IO) {
        val resource = getJson("${account.serverUrl}/.well-known/oauth-protected-resource")
        val issuer = resource["authorization_servers"]?.jsonArray?.firstOrNull()?.jsonPrimitive?.contentOrNull?.trimEnd('/')
            ?: throw SignInException("The server names no sign-in provider.")
        if (issuer.endsWith("/dev-issuer")) Provider.Dev(issuer) else Provider.Browser(issuer)
    }

    /** Starts a sign-in. [name] is the account name for the development issuer; other issuers ask in the browser. */
    suspend fun begin(name: String): Started = withContext(Dispatchers.IO) {
        val server = account.serverUrl
        val issuer = when (val p = provider()) {
            is Provider.Dev -> {
                val body = buildJsonObject {
                    put("sub", name)
                    put("ttl_s", DEV_TOKEN_SECS)
                }
                val tokens = tokens(postJson("${p.issuer}/token", body))
                account.storeTokens(tokens, account = null, tokenEndpoint = null)
                return@withContext Started.Done(finish())
            }
            is Provider.Browser -> p.issuer
        }
        if (clientId.isEmpty()) {
            throw SignInException("This build of Inza has no OAuth client ID for $issuer.")
        }
        val meta = runCatching { getJson("$issuer/.well-known/oauth-authorization-server") }
            .getOrElse { getJson("$issuer/.well-known/openid-configuration") }
        val authorize = meta.string("authorization_endpoint") ?: throw SignInException("$issuer offers no browser sign-in.")
        val tokenEndpoint = meta.string("token_endpoint") ?: throw SignInException("$issuer names no token endpoint.")
        val verifier = randomToken(32)
        val state = randomToken(16)
        account.pendingSignIn = AppJson.encodeToString(Pending.serializer(), Pending(verifier, state, tokenEndpoint, server))
        val url = Uri.parse(authorize).buildUpon()
            .appendQueryParameter("response_type", "code")
            .appendQueryParameter("client_id", clientId)
            .appendQueryParameter("redirect_uri", REDIRECT_URI)
            .appendQueryParameter("code_challenge", base64Url(MessageDigest.getInstance("SHA-256").digest(verifier.toByteArray())))
            .appendQueryParameter("code_challenge_method", "S256")
            .appendQueryParameter("scope", "openid profile offline_access")
            .appendQueryParameter("state", state)
            .appendQueryParameter("resource", server)
            .build()
        Started.OpenBrowser(url)
    }

    /** True for the browser's redirect back into the app. */
    fun isRedirect(uri: Uri): Boolean = uri.toString().startsWith(REDIRECT_URI)

    /** Finishes a browser sign-in with its redirect; returns the account name. */
    suspend fun complete(redirect: Uri): String = withContext(Dispatchers.IO) {
        val pending = account.pendingSignIn?.let { AppJson.decodeFromString(Pending.serializer(), it) }
            ?: throw SignInException("This sign-in was not started on this device. Try again.")
        account.pendingSignIn = null
        redirect.getQueryParameter("error")?.let {
            throw SignInException("Sign-in failed: ${redirect.getQueryParameter("error_description") ?: it}")
        }
        if (redirect.getQueryParameter("state") != pending.state) throw SignInException("The sign-in did not match. Try again.")
        if (pending.server != account.serverUrl) throw SignInException("The server changed during sign-in. Try again.")
        val code = redirect.getQueryParameter("code") ?: throw SignInException("The sign-in returned no code.")
        val form = FormBody.Builder()
            .add("grant_type", "authorization_code")
            .add("code", code)
            .add("redirect_uri", REDIRECT_URI)
            .add("client_id", clientId)
            .add("code_verifier", pending.verifier)
            .build()
        val tokens = tokens(post(pending.tokenEndpoint, form))
        account.storeTokens(tokens, account = null, tokenEndpoint = pending.tokenEndpoint)
        finish()
    }

    /**
     * The access token for the server, refreshed first when it ran out (or
     * when [renew], after the server refused it) and the provider gave a
     * refresh token. Null when signed out, or when there is no refresh
     * token or the provider refuses it; an [IOException] when it cannot be
     * reached.
     */
    suspend fun accessToken(renew: Boolean = false): String? = refresh.withLock {
        if (account.session.value == null) return null
        if (!renew && !account.tokenExpired) return account.accessToken
        val refreshToken = account.refreshToken ?: return null
        val endpoint = account.tokenEndpoint ?: return null
        withContext(Dispatchers.IO) {
            val form = FormBody.Builder()
                .add("grant_type", "refresh_token")
                .add("refresh_token", refreshToken)
                .add("client_id", clientId)
                .build()
            // A refused refresh means signing in again; a network failure propagates, to retry later.
            val tokens = try {
                tokens(post(endpoint, form))
            } catch (e: SignInException) {
                return@withContext null
            }
            account.storeTokens(tokens, account = account.session.value?.account, tokenEndpoint = endpoint)
            tokens.accessToken
        }
    }

    /** Asks the server whose token this is and remembers the account name. */
    private fun finish(): String = try {
        val token = account.accessToken ?: throw SignInException("The sign-in returned no token.")
        val request = Request.Builder().url("${account.serverUrl}/v1/api/me").header("Authorization", "Bearer $token").build()
        val name = execute(request).string("account") ?: throw SignInException("The server did not accept the sign-in.")
        account.setAccountName(name)
        name
    } catch (e: IOException) {
        account.signOut()
        throw e
    }

    private fun getJson(url: String): JsonObject = execute(Request.Builder().url(url).get().build())

    private fun postJson(url: String, body: JsonObject): JsonObject =
        post(url, body.toString().toRequestBody("application/json".toMediaType()))

    private fun post(url: String, body: RequestBody): JsonObject = execute(Request.Builder().url(url).post(body).build())

    private fun execute(request: Request): JsonObject = http.newCall(request).execute().use { r ->
        val text = r.body?.string().orEmpty()
        // A busy or failing provider is like no network: the caller tries again later.
        if (r.code == 429 || r.code >= 500) throw IOException("The sign-in server is not available (HTTP ${r.code}).")
        if (!r.isSuccessful) {
            val detail = runCatching { AppJson.parseToJsonElement(text).jsonObject }.getOrNull()
                ?.let { it.string("error_description") ?: it.string("error") }
            throw SignInException("Sign-in failed (HTTP ${r.code})" + (detail?.let { ": $it" } ?: "."))
        }
        runCatching { AppJson.parseToJsonElement(text).jsonObject }.getOrElse { throw SignInException("The server sent an unexpected reply.") }
    }

    /** A token response; a reply without a token is a failed sign-in, not a crash. */
    private fun tokens(reply: JsonObject): Tokens = try {
        AppJson.decodeFromJsonElement(Tokens.serializer(), reply)
    } catch (e: SerializationException) {
        throw SignInException("The sign-in returned no token.")
    }

    private fun JsonObject.string(key: String): String? = this[key]?.jsonPrimitive?.contentOrNull

    private fun randomToken(bytes: Int): String = base64Url(ByteArray(bytes).also(SecureRandom()::nextBytes))

    private fun base64Url(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)

    companion object {
        const val REDIRECT_URI = "dev.inza.app://oauth/callback"

        /** Development tokens last 30 days, as the desktop app asks. */
        private const val DEV_TOKEN_SECS = 30L * 24 * 3600
    }
}
