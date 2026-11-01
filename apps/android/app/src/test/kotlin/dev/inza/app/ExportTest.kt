package dev.inza.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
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
        var deleted = false
        val out = Full(4096)
        assertThrows(IOException::class.java) { writeWhole(bytes, { out }) { deleted = true } }
        assertTrue("the cut file is deleted", deleted)

        val whole = ByteArrayOutputStream()
        writeWhole(bytes, { whole }) { error("a whole write deletes nothing") }
        assertEquals(bytes.size, whole.size())
    }
}
