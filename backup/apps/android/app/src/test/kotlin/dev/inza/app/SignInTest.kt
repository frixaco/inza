package dev.inza.app

import androidx.test.core.app.ApplicationProvider
import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.account.Tokens
import dev.inza.app.core.userMessage
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.IOException

/** Sign-in and token refresh against a fake server: what the learner reads when they fail, and what stays signed in. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SignInTest {
    private val server = MockWebServer().apply { start() }
    private val base = server.url("").toString().trimEnd('/')
    private val account = Account(ApplicationProvider.getApplicationContext(), PlainSecrets).apply { setServerUrl(base).getOrThrow() }
    private val signIn = SignIn(account, OkHttpClient(), clientId = "")

    @After
    fun close() = server.shutdown()

    private fun json(body: String, code: Int = 200) = MockResponse().setResponseCode(code).setHeader("Content-Type", "application/json").setBody(body)

    private val devResource = json("""{"resource": "$base", "authorization_servers": ["$base/dev-issuer"]}""")

    private fun failure(block: suspend () -> Unit): String = runBlocking {
        try {
            block()
            fail("expected a failure")
            ""
        } catch (e: Exception) {
            e.userMessage()
        }
    }

    @Test
    fun theDevelopmentIssuerSignsInWithTheServersAccountName() = runBlocking<Unit> {
        server.enqueue(devResource)
        server.enqueue(json("""{"access_token": "t1", "expires_in": 3600}"""))
        server.enqueue(json("""{"account": "acct-7"}"""))
        assertEquals(SignIn.Started.Done("acct-7"), signIn.begin("me"))
        assertEquals("acct-7", account.session.value?.account)
        assertEquals("t1", signIn.accessToken())
        server.takeRequest()
        assertEquals("/dev-issuer/token", server.takeRequest().path)
        assertEquals("Bearer t1", server.takeRequest().getHeader("Authorization"))
    }

    @Test
    fun aServerThatRefusesTheNewTokenLeavesTheDeviceSignedOut() {
        server.enqueue(devResource)
        server.enqueue(json("""{"access_token": "t1"}"""))
        server.enqueue(json("""{"error": "invalid_token", "error_description": "unknown issuer"}""", 401))
        assertEquals("Sign-in failed (HTTP 401): unknown issuer", failure { signIn.begin("me") })
        assertNull(account.session.value)
        assertNull(runBlocking { signIn.accessToken() })
    }

    @Test
    fun theLearnerReadsWhyASignInCannotStart() {
        // Not an Inza server: a web page where the metadata should be.
        server.enqueue(MockResponse().setBody("<html>hello</html>"))
        assertEquals("The server sent an unexpected reply.", failure { signIn.begin("me") })
        server.enqueue(json("""{"resource": "$base"}"""))
        assertEquals("The server names no sign-in provider.", failure { signIn.begin("me") })
        server.enqueue(json("""{"authorization_servers": ["https://auth.example.com"]}"""))
        assertEquals("This build of Inza has no OAuth client ID for https://auth.example.com.", failure { signIn.begin("me") })

        server.shutdown()
        assertEquals("The server cannot be reached. Check its address and the network.", failure { signIn.begin("me") })
    }

    /**
     * The issuer's metadata and token answers are read up to 1 MiB, and the
     * server's own answers up to 16 MiB; a larger one fails the sign-in
     * with the sentence. The app read them whole before.
     */
    @Test
    fun anAnswerOverItsLimitFailsTheSignIn() {
        val pad = " ".repeat(1 shl 20)
        server.enqueue(devResource)
        server.enqueue(json("""{"access_token": "t1"}$pad"""))
        assertEquals("The sign-in server sent an answer larger than 1 MiB. Inza stopped reading it.", failure { signIn.begin("me") })

        server.enqueue(devResource)
        server.enqueue(json("""{"access_token": "t1"}"""))
        server.enqueue(json("""{"account": "acct-7"}""" + pad.repeat(16)))
        assertEquals("The server sent an answer larger than 16 MiB. Inza stopped reading it.", failure { signIn.begin("me") })
        assertNull(account.session.value)
    }

    @Test
    fun anExpiredTokenIsRefreshedOrTheLearnerSignsInAgain() = runBlocking<Unit> {
        val endpoint = server.url("/token").toString()
        account.storeTokens(Tokens("old", expiresInSecs = 0, refreshToken = "r1"), account = "acct-7", tokenEndpoint = endpoint)

        server.enqueue(json("""{"access_token": "new", "expires_in": 3600, "refresh_token": "r2"}"""))
        assertEquals("new", signIn.accessToken())
        assertEquals("grant_type=refresh_token&refresh_token=r1&client_id=", server.takeRequest().body.readUtf8())
        assertEquals("acct-7", account.session.value?.account)

        // A refused refresh, and a reply that is not a token, both mean signing in again.
        account.storeTokens(Tokens("old", expiresInSecs = 0, refreshToken = "r2"), account = "acct-7", tokenEndpoint = endpoint)
        server.enqueue(json("""{"error": "invalid_grant"}""", 400))
        assertNull(signIn.accessToken())
        server.enqueue(json("""{"token_type": "bearer"}"""))
        assertNull(signIn.accessToken())

        // A busy or unreachable provider is not a refusal: the caller retries later.
        server.enqueue(json("""{"error": "temporarily_unavailable"}""", 503))
        assertThrows(IOException::class.java) { runBlocking { signIn.accessToken() } }
        server.shutdown()
        assertThrows(IOException::class.java) { runBlocking { signIn.accessToken() } }
    }

    /**
     * The issuer names any `expires_in` it likes. A fraction, a huge or an
     * infinite number did not decode as a whole number, so a renewal "had
     * no token" and the learner had to sign in again; a huge whole number
     * overflowed the expiry. It is now kept to 0 s … 1 day, and a value
     * that is not a number means no known expiry.
     */
    @Test
    fun aHostileExpiresInKeepsTheSignIn() = runBlocking<Unit> {
        val endpoint = server.url("/token").toString()
        val day = 86_400_000L
        for ((ttl, expect) in listOf("-1e400" to 0L, "-5" to 0L, "1e300" to day, "9223372036854775807" to day, "2.5" to 2_000L, "\"soon\"" to null)) {
            account.storeTokens(Tokens("old", expiresInSecs = 0, refreshToken = "r1"), account = "acct-7", tokenEndpoint = endpoint)
            server.enqueue(json("""{"access_token": "new", "refresh_token": "r2", "expires_in": $ttl}"""))
            val before = System.currentTimeMillis()
            assertEquals("expires_in $ttl", "new", signIn.accessToken())
            server.takeRequest()
            assertEquals("expires_in $ttl", "acct-7", account.session.value?.account)
            val left = account.session.value?.expiresAtMs?.let { it - before }
            if (expect == null) assertNull("expires_in $ttl", left) else assertEquals("expires_in $ttl", expect.toDouble(), left!!.toDouble(), 2_000.0)
        }
    }

    /**
     * An http:// server on the network was saved, then every sign-in and
     * sync failed with "the connection failed" (the network security
     * config refuses cleartext there, else the tokens went in the clear).
     * Now the address is refused when it is saved, with what to write.
     */
    @Test
    fun anHttpServerIsOnlyThisMachineOrTheEmulatorsHost() {
        val refused = account.setServerUrl("http://inza.example.com").exceptionOrNull()?.message
        assertEquals("Use https:// for this server. Inza sends your sign-in only over an encrypted connection.", refused)
        assertEquals(base, account.serverUrl)
        for (ok in listOf("https://inza.example.com", "http://10.0.2.2:8080", "http://localhost:18530", "http://127.0.0.1:1")) {
            assertEquals(ok, account.setServerUrl(ok).getOrNull())
        }
        assertTrue(account.setServerUrl("ftp://inza.example.com").isFailure)
    }

    /** A browser sign-in against [issuer]'s metadata [meta] (the issuer's own path on the mock server). */
    private fun browserIssuer(meta: (issuer: String) -> String): Pair<SignIn, String> {
        val issuer = "$base/issuer"
        server.enqueue(json("""{"resource": "$base", "authorization_servers": ["$issuer"]}"""))
        server.enqueue(json(meta(issuer)))
        return SignIn(account, OkHttpClient(), clientId = "cid") to issuer
    }

    /**
     * RFC 8414 §3.3: the metadata names the issuer it came from. Metadata
     * that names another issuer (a mix-up, or a hostile host) sent the
     * learner to its sign-in page and the code to its token endpoint.
     */
    @Test
    fun issuerMetadataOfAnotherIssuerIsRefused() {
        val (evil, issuer) = browserIssuer {
            """{"issuer": "https://evil.example.com", "authorization_endpoint": "https://evil.example.com/authorize", "token_endpoint": "https://evil.example.com/token"}"""
        }
        assertEquals("$issuer sent the sign-in details of https://evil.example.com.", failure { evil.begin("") })
        assertNull(account.pendingSignIn)

        // The same issuer with a trailing slash.
        val (same, _) = browserIssuer { """{"issuer": "$it/", "authorization_endpoint": "https://auth.example.com/authorize", "token_endpoint": "$it/token"}""" }
        val started = runBlocking { same.begin("") }
        assertTrue("$started", started is SignIn.Started.OpenBrowser)
    }

    /** The issuer names the page the browser opens: only a web page, never an app's link (`intent:`) or a file. */
    @Test
    fun onlyAWebPageOpensForSignIn() {
        for (page in listOf("intent://evil#Intent;scheme=x;end", "file:///sdcard/a.html", "javascript:alert(1)", "dev.inza.app://oauth/callback?code=x")) {
            val (signIn, issuer) = browserIssuer { """{"issuer": "$it", "authorization_endpoint": "$page", "token_endpoint": "$it/token"}""" }
            assertEquals(page, "$issuer offers no browser sign-in.", failure { signIn.begin("") })
        }
        val (signIn, issuer) = browserIssuer { """{"issuer": "$it", "authorization_endpoint": "https://auth.example.com/a", "token_endpoint": "file:///token"}""" }
        assertEquals("$issuer names no token endpoint.", failure { signIn.begin("") })
    }

    /**
     * Any app or web page can open `dev.inza.app://oauth/callback`. Only
     * the answer with this sign-in's state counts: another one (here with
     * an error) no longer ends the sign-in that waits in the browser.
     */
    @Test
    fun aRedirectWithAnotherStateDoesNotEndTheSignIn() = runBlocking<Unit> {
        val (signIn, issuer) = browserIssuer { """{"issuer": "$it", "authorization_endpoint": "$it/authorize", "token_endpoint": "$it/token"}""" }
        val url = (signIn.begin("") as SignIn.Started.OpenBrowser).url
        val state = url.getQueryParameter("state")!!
        val forged = android.net.Uri.parse("${SignIn.REDIRECT_URI}?error=access_denied&state=forged")
        assertEquals("The sign-in did not match. Try again.", failure { signIn.complete(forged) })

        server.enqueue(json("""{"access_token": "t1", "expires_in": 3600}"""))
        server.enqueue(json("""{"account": "acct-7"}"""))
        assertEquals("acct-7", signIn.complete(android.net.Uri.parse("${SignIn.REDIRECT_URI}?code=c1&state=$state")))
        server.takeRequest()
        server.takeRequest()
        assertEquals("$issuer/token".removePrefix(base), server.takeRequest().path)
    }

    /**
     * A renewal replaces the refresh token, and the provider no longer takes
     * the old one. When the Keystore refuses to seal the new tokens, the
     * renewal still counts, and the next renewal sends the new refresh token.
     */
    @Test
    fun aRenewalTheKeystoreRefusesToStoreKeepsTheDeviceSignedIn() = runBlocking<Unit> {
        var refuse = false
        val keystore = object : dev.inza.app.account.Secrets {
            override fun seal(plain: String) = if (refuse) throw java.security.ProviderException("Keystore operation failed") else plain
            override fun open(sealed: String) = sealed
        }
        val account = Account(ApplicationProvider.getApplicationContext(), keystore).apply { setServerUrl(base).getOrThrow() }
        val signIn = SignIn(account, OkHttpClient(), clientId = "")
        val endpoint = server.url("/token").toString()
        account.storeTokens(Tokens("old", expiresInSecs = 0, refreshToken = "r1"), account = "acct-7", tokenEndpoint = endpoint)

        refuse = true
        server.enqueue(json("""{"access_token": "a2", "expires_in": 3600, "refresh_token": "r2"}"""))
        assertEquals("a2", signIn.accessToken())
        assertEquals("acct-7", account.session.value?.account)
        server.takeRequest()

        server.enqueue(json("""{"access_token": "a3", "expires_in": 3600, "refresh_token": "r3"}"""))
        assertEquals("a3", signIn.accessToken(renew = true))
        assertEquals("grant_type=refresh_token&refresh_token=r2&client_id=", server.takeRequest().body.readUtf8())
    }
}
