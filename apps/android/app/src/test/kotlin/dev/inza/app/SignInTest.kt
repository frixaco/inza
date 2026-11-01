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
