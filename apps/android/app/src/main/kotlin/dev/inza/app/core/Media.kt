package dev.inza.app.core

import android.content.Context
import android.graphics.BitmapFactory
import android.media.MediaPlayer
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import dev.inza.cardview.MediaRenderer
import dev.inza.ffi.HttpTransport
import dev.inza.cardview.PlaceholderMediaRenderer
import dev.inza.cardview.model.MediaSlot
import dev.inza.cardview.model.OcclusionNode
import dev.inza.cardview.model.PlayItem
import dev.inza.cardview.theme.InzaTokens
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Media bytes for a shown card: from this device's store, or, when the
 * blob is not here yet, fetched on demand from the server (`fetch_media`,
 * SYNC §10). [http] is null when signed out: then only local blobs show.
 */
class MediaSource(private val core: Core, private val http: () -> HttpTransport?) {
    /** The bytes, or null to keep the placeholder (not on the server yet, offline, signed out). */
    suspend fun bytes(info: MediaInfo): ByteArray? = try {
        if (info.available) {
            core.media(info.sha256)
        } else {
            http()?.let { core.fetchMedia(it, info.sha256) }
        }
    } catch (e: Exception) {
        null
    }
}

/**
 * Images and occlusion pictures of a shown card. The card names assets by
 * path; the shown card maps each path to its blob. A blob that is not on
 * the device keeps the native placeholder while it is fetched; [revision]
 * changes after each sync, which retries a fetch that found nothing.
 */
class StoreMediaRenderer(
    private val source: MediaSource,
    private val media: Map<String, MediaInfo>,
    private val revision: () -> Int,
) : MediaRenderer {
    @Composable
    private fun rememberImage(src: String): ImageBitmap? {
        val info = media[src]
        val retry = if (info?.available == false) revision() else 0
        val image by produceState<ImageBitmap?>(null, info?.sha256, retry) {
            if (info == null) return@produceState
            val bytes = source.bytes(info) ?: return@produceState
            value = withContext(Dispatchers.Default) {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            }
        }
        return image
    }

    @Composable
    override fun Visual(slot: MediaSlot, modifier: Modifier) {
        val image = if (slot.kind == dev.inza.cardview.model.MediaKind.Image) rememberImage(slot.src) else null
        if (image == null) {
            PlaceholderMediaRenderer.Visual(slot, modifier)
            return
        }
        Box(modifier.clip(RoundedCornerShape(InzaTokens.r3))) {
            Image(image, contentDescription = slot.alt, modifier = Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
        }
    }

    @Composable
    override fun OcclusionImage(node: OcclusionNode, modifier: Modifier) {
        val image = rememberImage(node.src)
        if (image == null) {
            PlaceholderMediaRenderer.OcclusionImage(node, modifier)
            return
        }
        Image(image, contentDescription = null, modifier = modifier, contentScale = ContentScale.FillBounds)
    }
}

/** Plays a card's audio and video sound, one item after another. */
class AudioPlayer(private val context: Context, private val source: MediaSource) {
    private var player: MediaPlayer? = null
    private var queue: ArrayDeque<File> = ArrayDeque()

    /** Stops what is playing and plays [items] in order. */
    suspend fun play(items: List<PlayItem>, media: Map<String, MediaInfo>) {
        stop()
        val files = items.mapNotNull { item -> media[item.src]?.let { file(it, item.src) } }
        queue = ArrayDeque(files)
        withContext(Dispatchers.Main) { next() }
    }

    suspend fun play(slot: MediaSlot, media: Map<String, MediaInfo>) =
        play(listOf(PlayItem(slot.key, slot.kind, slot.src)), media)

    /** A cache file for MediaPlayer; a blob not on the device is fetched first (null: not available yet). */
    private suspend fun file(info: MediaInfo, src: String): File? {
        val dir = File(context.cacheDir, "media").apply { mkdirs() }
        val f = File(dir, info.sha256 + "." + src.substringAfterLast('.', "bin"))
        if (f.exists()) return f
        val bytes = source.bytes(info) ?: return null
        return withContext(Dispatchers.IO) { f.apply { writeBytes(bytes) } }
    }

    private fun next() {
        val f = queue.removeFirstOrNull() ?: return
        val mp = MediaPlayer()
        player = mp
        fun done() {
            mp.release()
            if (player === mp) player = null
            next()
        }
        try {
            mp.setDataSource(f.absolutePath)
            mp.setOnCompletionListener { done() }
            mp.setOnErrorListener { _, _, _ -> done(); true }
            mp.prepare()
            mp.start()
        } catch (e: Exception) {
            done()
        }
    }

    fun stop() {
        queue.clear()
        player?.runCatching { stop(); release() }
        player = null
    }
}
