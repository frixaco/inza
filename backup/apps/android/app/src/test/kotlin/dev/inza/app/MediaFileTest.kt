package dev.inza.app

import dev.inza.app.core.Core
import dev.inza.app.core.MediaInfo
import dev.inza.app.media.MediaRepository
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File
import java.nio.file.Files

/** A blob as a file for the players, when the cache cannot take it. */
// In the sandbox like every test that loads the core: the core keeps the callbacks of one class loader (CoreTest).
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MediaFileTest {
    private val dir: File = Files.createTempDirectory("inza-media").toFile()

    @After
    fun close() {
        dir.deleteRecursively()
    }

    @Test
    fun aCacheThatCannotTakeTheFileGivesThePlaceholder() = runBlocking<Unit> {
        val core = Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath))
        val info = MediaInfo("ab".repeat(32), available = false)
        // The cache folder cannot be written, as on a full disk: the write fails.
        val cache = File(dir, "cache").apply { mkdirs() }
        File(cache, "media").writeText("in the way")
        val blocked = MediaRepository(core, { ByteArray(10) }, MainScope(), cache)
        assertNull(blocked.file(info, "assets/audio/a.mp3"))

        val ok = MediaRepository(core, { ByteArray(10) }, MainScope(), File(dir, "ok"))
        assertEquals(10L, ok.file(info, "assets/audio/a.mp3")!!.length())
    }
}
