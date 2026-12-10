package dev.inza.app.account

import android.net.Uri
import android.util.Base64
import dev.inza.app.core.AppJson
import dev.inza.app.sync.AnswerLimit
import dev.inza.app.sync.AnswerTooLarge
import dev.inza.app.sync.bytesUpTo
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import okhttp3.Call
import okhttp3.FormBody
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.Response
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.IOException
import java.security.MessageDigest
import java.security.SecureRandom

/** An OAuth token response; [expiresInSecs] is the issuer's `expires_in`, kept to 0 s … 1 day. */
data class Tokens(
    val accessToken: String,
    val expiresInSecs: Long? = null,
    val refreshToken: String? = null,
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
        // RFC 8414 §3.3: the metadata names the issuer it came from, else its pages are not this issuer's.
        val named = meta.string("issuer")?.trimEnd('/')
        if (named != issuer) throw SignInException("$issuer sent the sign-in details of ${named ?: "no issuer"}.")
        // The browser opens the page: an `intent:` or `file:` URL would open an app or a file instead.
        val authorize = meta.string("authorization_endpoint")?.takeIf(::isWebUrl) ?: throw SignInException("$issuer offers no browser sign-in.")
        val tokenEndpoint = meta.string("token_endpoint")?.takeIf(::isWebUrl) ?: throw SignInException("$issuer names no token endpoint.")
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
        // Any app or page can open the redirect: only the answer with this sign-in's state counts (RFC 6749 §10.12).
        if (redirect.getQueryParameter("state") != pending.state) throw SignInException("The sign-in did not match. Try again.")
        account.pendingSignIn = null
        redirect.getQueryParameter("error")?.let {
            throw SignInException("Sign-in failed: ${redirect.getQueryParameter("error_description") ?: it}")
        }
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
        val name = execute(request, AnswerLimit.Server).string("account") ?: throw SignInException("The server did not accept the sign-in.")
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

    /** A JSON object from [request]; the answer is read up to [limit] ([AnswerTooLarge]). */
    private fun execute(request: Request, limit: AnswerLimit = AnswerLimit.Issuer): JsonObject {
        val call = http.newCall(request)
        return call.execute().use { r -> json(r, call, limit) }
    }

    private fun json(r: Response, call: Call, limit: AnswerLimit): JsonObject {
        val text = try {
            r.body?.bytesUpTo(limit)?.decodeToString().orEmpty()
        } catch (e: AnswerTooLarge) {
            call.cancel()
            throw e
        }
        // A busy or failing provider is like no network: the caller tries again later.
        if (r.code == 429 || r.code >= 500) throw IOException("The sign-in server is not available (HTTP ${r.code}).")
        if (!r.isSuccessful) {
            val detail = runCatching { AppJson.parseToJsonElement(text).jsonObject }.getOrNull()
                ?.let { it.string("error_description") ?: it.string("error") }
            throw SignInException("Sign-in failed (HTTP ${r.code})" + (detail?.let { ": $it" } ?: "."))
        }
        return runCatching { AppJson.parseToJsonElement(text).jsonObject }.getOrElse { throw SignInException("The server sent an unexpected reply.") }
    }

    /**
     * A token response; a reply without a token is a failed sign-in, not a
     * crash. `expires_in` is the issuer's word, kept to 0 s … 1 day: a
     * fraction or a huge number is still a token, and one that is not a
     * number gives no expiry.
     */
    private fun tokens(reply: JsonObject): Tokens {
        val access = (reply["access_token"] as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotEmpty() }
            ?: throw SignInException("The sign-in returned no token.")
        val expires = (reply["expires_in"] as? JsonPrimitive)?.takeIf { !it.isString }?.doubleOrNull
            ?.let { if (it.isNaN()) null else it.coerceIn(0.0, MAX_TOKEN_SECS.toDouble()) }
        return Tokens(
            accessToken = access,
            expiresInSecs = expires?.toLong(),
            refreshToken = (reply["refresh_token"] as? JsonPrimitive)?.takeIf { it.isString }?.content,
        )
    }

    private fun isWebUrl(url: String): Boolean = Uri.parse(url).let { it.scheme in setOf("https", "http") && !it.host.isNullOrEmpty() }

    private fun JsonObject.string(key: String): String? = this[key]?.jsonPrimitive?.contentOrNull

    private fun randomToken(bytes: Int): String = base64Url(ByteArray(bytes).also(SecureRandom()::nextBytes))

    private fun base64Url(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP)

    companion object {
        const val REDIRECT_URI = "dev.inza.app://oauth/callback"

        /** The longest an access token is used before it is renewed. */
        private const val MAX_TOKEN_SECS = 86_400L

        /** Development tokens last 30 days, as the desktop app asks. */
        private const val DEV_TOKEN_SECS = 30L * 24 * 3600
    }
}
