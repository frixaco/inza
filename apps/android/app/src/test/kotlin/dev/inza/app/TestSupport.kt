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

/**
 * A loopback HTTP server that answers one request with [size] bytes,
 * streamed, with a `Content-Length` of [declare] or none (the body ends
 * when the connection closes). [sent] is how many body bytes left it
 * before the client stopped reading.
 */
class StreamingServer(private val size: Long, private val declare: Long? = null) : AutoCloseable {
    private val socket = java.net.ServerSocket(0, 1, java.net.InetAddress.getLoopbackAddress())
    val url = "http://127.0.0.1:${socket.localPort}"
    private val result = java.util.concurrent.LinkedBlockingQueue<Long>()

    init {
        kotlin.concurrent.thread(isDaemon = true) {
            socket.accept().use { c ->
                val input = java.io.DataInputStream(c.getInputStream().buffered())
                // The request: headers up to a blank line, then its body.
                var length = 0
                while (true) {
                    val line = generateSequence { input.read().takeIf { it >= 0 && it != '\n'.code } }
                        .map { it.toChar() }.joinToString("").trimEnd('\r')
                    if (line.isEmpty()) break
                    if (line.startsWith("Content-Length:", ignoreCase = true)) length = line.substringAfter(':').trim().toInt()
                }
                input.skipBytes(length)
                var sent = 0L
                try {
                    val out = c.getOutputStream()
                    val head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n" +
                        (declare?.let { "Content-Length: $it\r\n" } ?: "") + "Connection: close\r\n\r\n"
                    out.write(head.toByteArray())
                    val chunk = ByteArray(64 * 1024)
                    while (sent < size) {
                        val n = minOf(chunk.size.toLong(), size - sent).toInt()
                        out.write(chunk, 0, n)
                        sent += n
                    }
                    out.flush()
                } catch (e: java.io.IOException) {
                    // The client stopped reading.
                }
                result.put(sent)
            }
        }
    }

    fun sent(): Long = result.poll(60, java.util.concurrent.TimeUnit.SECONDS) ?: error("the server did not finish")

    override fun close() = socket.close()
}
