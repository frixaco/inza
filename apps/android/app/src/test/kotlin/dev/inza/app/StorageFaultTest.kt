package dev.inza.app

import androidx.test.core.app.ApplicationProvider
import dev.inza.app.core.DAMAGED
import dev.inza.app.core.STORAGE_FULL
import dev.inza.app.core.toUserError
import dev.inza.ffi.InzaException
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.io.IOException

/** The account database when it cannot be opened, and storage errors as the learner reads them. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class StorageFaultTest {
    private val app = ApplicationProvider.getApplicationContext<InzaApplication>()
    private val dir = File(app.filesDir, "account")

    @After
    fun close() {
        app.graphs.value?.getOrNull()?.close()
        dir.deleteRecursively()
    }

    /** A database that could not open once (here its folder is a file) opens on the next try, once the cause is gone. */
    @Test
    fun aFailedOpenIsNotRemembered() {
        dir.deleteRecursively()
        dir.writeText("in the way")
        assertTrue(app.graph.isFailure)
        dir.delete()
        assertTrue("the next use opens it again", app.graph.isSuccess)
        assertTrue(app.graphs.value!!.isSuccess)
    }

    /** A damaged file says so, and Start over keeps it aside, unchanged, and opens an empty account. */
    @Test
    fun aDamagedDatabaseIsToldAndStartsOver() = runBlocking<Unit> {
        dir.mkdirs()
        val bytes = ByteArray(8192) { (it * 31).toByte() }
        File(dir, "inza.sqlite").writeBytes(bytes)
        val error = app.graph.exceptionOrNull()!!.toUserError()
        assertEquals(DAMAGED, error.kind)
        assertEquals("The account's database on this device is damaged.", error.message)

        app.startOver()
        val graph = app.graph.getOrThrow()
        assertTrue(graph.core.decks().isEmpty())
        val aside = dir.listFiles()!!.single { it.name.startsWith("inza.sqlite.damaged-") && !it.name.endsWith("-wal") && !it.name.endsWith("-shm") }
        assertTrue("the damaged file is kept unchanged", aside.readBytes().contentEquals(bytes))
    }

    @Test
    fun aFullDiskSaysSoAndNotSQLitesText() {
        val sqlite = InzaException.Failed("storage", "sqlite: database or disk is full", """{"kind":"storage","message":"sqlite: database or disk is full"}""")
        assertEquals(STORAGE_FULL, sqlite.toUserError().kind)
        assertEquals("This device is out of storage space. Free some space and try again.", sqlite.toUserError().message)
        // An import on a full disk, as the emulator gave it: the event log's commit under the core.
        val commit = InzaException.Failed("sync", "sync: sqlite: database or disk is full", """{"kind":"sync","message":"sync: sqlite: database or disk is full"}""")
        assertEquals(STORAGE_FULL, commit.toUserError().kind)
        // Copying a package to the import folder: not "the connection to the server failed".
        assertEquals(STORAGE_FULL, IOException("write failed: ENOSPC (No space left on device)").toUserError().kind)
    }
}
