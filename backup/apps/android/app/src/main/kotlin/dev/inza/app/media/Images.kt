package dev.inza.app.media

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.util.LruCache
import com.caverock.androidsvg.SVG
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.roundToInt

/** A decoded image: a still bitmap, or an animated GIF or WebP that the view starts. */
sealed interface DecodedImage {
    class Still(val bitmap: Bitmap) : DecodedImage
    class Animated(val drawable: AnimatedImageDrawable) : DecodedImage
}

/**
 * Decodes media images for cards: GIF, animated WebP, and SVG as well as
 * the still formats (DECK_DESIGN §7). Large pictures are scaled down while
 * decoding to at most [MAX_EDGE] pixels on their longer side, so a 6000 px
 * photo in a deck does not take 140 MB of memory; pictures over
 * [MAX_PIXELS] are not decoded at all.
 */
object ImageDecoding {
    const val MAX_EDGE = 2048

    /**
     * The most pixels an image may have to be decoded: 50 megapixels, more
     * than a 48 MP phone photo. A file of a few bytes can claim a picture
     * of 10 000 × 10 000 (400 MB decoded); such an image keeps its
     * placeholder.
     */
    const val MAX_PIXELS = 50_000_000L

    /** One decode at a time: a card with several large images decoded them on every core at once. */
    private val one = Any()

    fun decode(bytes: ByteArray): DecodedImage? = synchronized(one) {
        if (isSvg(bytes)) decodeSvg(bytes)?.let(DecodedImage::Still) else decodeRaster(bytes)
    }

    private fun decodeRaster(bytes: ByteArray): DecodedImage? = runCatching {
        val source = ImageDecoder.createSource(ByteBuffer.wrap(bytes))
        val drawable: Drawable = ImageDecoder.decodeDrawable(source) { decoder, info, _ ->
            // The header says the size before any pixel is decoded.
            if (info.size.width.toLong() * info.size.height > MAX_PIXELS) throw IllegalArgumentException("image too large")
            val edge = max(info.size.width, info.size.height)
            if (edge > MAX_EDGE) {
                val scale = MAX_EDGE.toFloat() / edge
                decoder.setTargetSize((info.size.width * scale).roundToInt().coerceAtLeast(1), (info.size.height * scale).roundToInt().coerceAtLeast(1))
            }
        }
        when (drawable) {
            is AnimatedImageDrawable -> DecodedImage.Animated(drawable)
            else -> DecodedImage.Still(drawable.toBitmap())
        }
    }.getOrNull()

    private fun decodeSvg(bytes: ByteArray): Bitmap? = runCatching {
        val svg = SVG.getFromInputStream(bytes.inputStream())
        val (w, h) = svgSize(svg)
        val scale = minOf(1f, MAX_EDGE.toFloat() / max(w, h))
        val width = (w * scale).roundToInt().coerceAtLeast(1)
        val height = (h * scale).roundToInt().coerceAtLeast(1)
        svg.setDocumentWidth(width.toFloat())
        svg.setDocumentHeight(height.toFloat())
        Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).also { svg.renderToCanvas(Canvas(it)) }
    }.getOrNull()

    /** The SVG's own size, from its width and height or its view box; 512 px square without either. */
    private fun svgSize(svg: SVG): Pair<Float, Float> {
        val w = svg.documentWidth
        val h = svg.documentHeight
        if (w > 0 && h > 0) return w to h
        val box = svg.documentViewBox
        if (box != null && box.width() > 0 && box.height() > 0) {
            val scale = 512f / max(box.width(), box.height())
            return box.width() * scale to box.height() * scale
        }
        return 512f to 512f
    }

    /** SVG starts with markup; a raster format starts with binary magic bytes. */
    internal fun isSvg(bytes: ByteArray): Boolean {
        val head = String(bytes, 0, minOf(bytes.size, 512), Charsets.UTF_8).trimStart('\uFEFF', ' ', '\n', '\r', '\t')
        return head.startsWith("<svg") || (head.startsWith("<") && head.contains("<svg"))
    }

    private fun Drawable.toBitmap(): Bitmap {
        if (this is BitmapDrawable) return bitmap
        val bitmap = Bitmap.createBitmap(intrinsicWidth.coerceAtLeast(1), intrinsicHeight.coerceAtLeast(1), Bitmap.Config.ARGB_8888)
        setBounds(0, 0, bitmap.width, bitmap.height)
        draw(Canvas(bitmap))
        return bitmap
    }
}

/**
 * Decoded still images by blob, sized by bytes (an eighth of the app's
 * memory). Animated images are not cached: each view owns its playback.
 */
class ImageCache(maxBytes: Int = (Runtime.getRuntime().maxMemory() / 8).toInt()) {
    private val cache = object : LruCache<String, Bitmap>(maxBytes) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }

    operator fun get(sha256: String): Bitmap? = cache.get(sha256)

    fun put(sha256: String, bitmap: Bitmap) {
        cache.put(sha256, bitmap)
    }
}
