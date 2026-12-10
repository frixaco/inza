package dev.inza.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException

/** An export to the place the learner picked, when the disk fills up during the write. */
class ExportTest {
    /** A stream that takes [room] bytes, then fails as a full disk does. */
    private class Full(private val room: Int) : ByteArrayOutputStream() {
        override fun write(b: ByteArray, off: Int, len: Int) {
            if (size() + len > room) {
                super.write(b, off, room - size())
                throw IOException("write failed: ENOSPC (No space left on device)")
            }
            super.write(b, off, len)
        }
    }

    @Test
    fun aFullDiskLeavesNoCutPackage() {
        val bytes = ByteArray(100_000) { it.toByte() }
        val file = File.createTempFile("export", ".zip").apply { writeBytes(bytes); deleteOnExit() }
        var deleted = false
        val out = Full(4096)
        assertThrows(IOException::class.java) { writeWhole(file, { out }) { deleted = true } }
        assertTrue("the cut file is deleted", deleted)

        val whole = ByteArrayOutputStream()
        writeWhole(file, { whole }) { error("a whole write deletes nothing") }
        assertTrue(bytes.contentEquals(whole.toByteArray()))
    }

    /**
     * The system's save dialog gets the deck title as the file name. No
     * document bounds a title: 300 letters (or 100 kanji, 300 bytes) went
     * over the 255-byte file name limit and the export failed, and `/` or
     * `:` went into the name. The name is now at most 200 bytes of the
     * title, without characters that file systems refuse.
     */
    @Test
    fun theFileNameIsAShortSafePartOfTheTitle() {
        for (title in listOf("a".repeat(300), "漢".repeat(100), "😀".repeat(100))) {
            val name = exportFileName(title)
            assertTrue(name, name.endsWith(".zip") && name.toByteArray().size <= 204)
            assertTrue(name, title.startsWith(name.removeSuffix(".zip")))
        }
        assertEquals("a-b-c.zip", exportFileName("a/b:c"))
        assertEquals("x.zip", exportFileName("../x"))
        assertEquals("Kaishi 1.5k.zip", exportFileName("Kaishi 1.5k"))
        assertEquals("deck.zip", exportFileName("\u0000/."))
    }
}
