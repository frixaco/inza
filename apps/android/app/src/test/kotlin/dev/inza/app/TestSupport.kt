package dev.inza.app

import androidx.test.core.app.ApplicationProvider
import dev.inza.app.account.Account
import dev.inza.app.account.Secrets
import dev.inza.app.account.Tokens
import dev.inza.app.ui.Fixture
import dev.inza.app.ui.parseFixture
import dev.inza.cardview.CardViewHooks
import java.io.File

/** The painter's hooks on the JVM: placeholder math and media, the fake typed comparison. */
val testHooks = CardViewHooks(comparer = FakeTypedComparer)

/** The fixture cards of crates/render/fixtures/cards (Gradle passes the folder), by name. */
fun fixtures(): List<Fixture> {
    val dir = File(System.getProperty("inza.fixtures") ?: error("inza.fixtures is not set"))
    return dir.listFiles { f -> f.name.endsWith(".expected.json") }!!.sortedBy { it.name }.map {
        parseFixture(it.name.removeSuffix(".expected.json"), it.readText())
    }
}

/** Tokens in the clear: Robolectric has no Android Keystore. */
object PlainSecrets : Secrets {
    override fun seal(plain: String) = plain
    override fun open(sealed: String) = sealed
}

/** An account signed in to [server] with a token that does not run out. */
fun signedInAccount(server: String): Account {
    val account = Account(ApplicationProvider.getApplicationContext(), PlainSecrets)
    account.setServerUrl(server).getOrThrow()
    account.storeTokens(Tokens("token"), account = "tester", tokenEndpoint = null)
    return account
}
