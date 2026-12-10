package dev.inza.app

import dev.inza.app.media.DecodedImage
import dev.inza.app.media.ImageDecoding
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.util.zip.CRC32
import java.util.zip.Deflater
import java.util.zip.DeflaterOutputStream

/**
 * A tiny file can claim a huge picture: a 42-byte GIF of 10 000 × 10 000
 * (400 MB of pixels) or a 50 KB PNG of 20 000 × 20 000. Such an image is
 * not decoded (the card keeps its placeholder); a 48 megapixel photo
 * still is, at most 2048 px on its longer side.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class ImageDecodingTest {
    /** A GIF whose screen is [w]×[h] with one 1×1 frame. */
    private fun gif(w: Int, h: Int): ByteArray {
        val out = ByteArrayOutputStream()
        out.write("GIF89a".toByteArray())
        out.write(byteArrayOf(w.toByte(), (w shr 8).toByte(), h.toByte(), (h shr 8).toByte(), 0, 0, 0))
        out.write(byteArrayOf(0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0x80.toByte()))
        out.write(byteArrayOf(0, 0, 0, 255.toByte(), 255.toByte(), 255.toByte()))
        out.write(byteArrayOf(2, 2, 0x44, 0x01, 0, 0x3b))
        return out.toByteArray()
    }

    /** A black 1-bit grayscale PNG of [w]×[h]: its rows of zeros deflate to almost nothing. */
    private fun png(w: Int, h: Int): ByteArray {
        val out = ByteArrayOutputStream()
        out.write(byteArrayOf(0x89.toByte(), 'P'.code.toByte(), 'N'.code.toByte(), 'G'.code.toByte(), 13, 10, 26, 10))
        fun chunk(type: String, data: ByteArray) {
            out.write(ByteBuffer.allocate(4).putInt(data.size).array())
            val body = type.toByteArray() + data
            out.write(body)
            out.write(ByteBuffer.allocate(4).putInt(CRC32().apply { update(body) }.value.toInt()).array())
        }
        chunk("IHDR", ByteBuffer.allocate(13).putInt(w).putInt(h).put(1).put(0).put(0).put(0).put(0).array())
        val idat = ByteArrayOutputStream()
        DeflaterOutputStream(idat, Deflater(9)).use { z ->
            val row = ByteArray(1 + (w + 7) / 8)
            repeat(h) { z.write(row) }
        }
        chunk("IDAT", idat.toByteArray())
        chunk("IEND", ByteArray(0))
        return out.toByteArray()
    }

    private fun size(image: DecodedImage?): Pair<Int, Int>? = when (image) {
        is DecodedImage.Still -> image.bitmap.width to image.bitmap.height
        is DecodedImage.Animated -> image.drawable.intrinsicWidth to image.drawable.intrinsicHeight
        null -> null
    }

    @Test
    fun aTinyFileWithAHugePictureIsNotDecoded() {
        assertEquals(300 to 200, size(ImageDecoding.decode(gif(300, 200))))
        assertEquals(true, gif(10_000, 10_000).size < 64)
        assertNull(size(ImageDecoding.decode(gif(10_000, 10_000))))

        val bomb = png(20_000, 20_000)
        assertEquals(true, bomb.size < 100_000)
        assertNull(size(ImageDecoding.decode(bomb)))

        assertEquals(2048 to 1536, size(ImageDecoding.decode(png(8_000, 6_000))))
    }
}
