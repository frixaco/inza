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
import dev.inza.cardview.PlaceholderMediaRenderer
import dev.inza.cardview.model.MediaSlot
import dev.inza.cardview.model.OcclusionNode
import dev.inza.cardview.model.PlayItem
import dev.inza.cardview.theme.InzaTokens
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Images and occlusion pictures from this device's media store. The card
 * names assets by path; the shown card maps each path to its blob. A blob
 * that is not on the device yet keeps the native placeholder.
 */
class StoreMediaRenderer(private val core: Core, private val media: Map<String, MediaInfo>) : MediaRenderer {
    @Composable
    private fun rememberImage(src: String): ImageBitmap? {
        val info = media[src]
        val image by produceState<ImageBitmap?>(null, info?.sha256) {
            if (info == null || !info.available) return@produceState
            value = withContext(Dispatchers.IO) {
                core.media(info.sha256)?.let { BitmapFactory.decodeByteArray(it, 0, it.size)?.asImageBitmap() }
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
class AudioPlayer(private val context: Context, private val core: Core) {
    private var player: MediaPlayer? = null
    private var queue: ArrayDeque<File> = ArrayDeque()

    /** Stops what is playing and plays [items] in order. */
    suspend fun play(items: List<PlayItem>, media: Map<String, MediaInfo>) {
        stop()
        val files = items.mapNotNull { item -> media[item.src]?.takeIf { it.available }?.let { file(it.sha256, item.src) } }
        queue = ArrayDeque(files)
        withContext(Dispatchers.Main) { next() }
    }

    suspend fun play(slot: MediaSlot, media: Map<String, MediaInfo>) =
        play(listOf(PlayItem(slot.key, slot.kind, slot.src)), media)

    private suspend fun file(sha: String, src: String): File? = withContext(Dispatchers.IO) {
        val dir = File(context.cacheDir, "media").apply { mkdirs() }
        val f = File(dir, sha + "." + src.substringAfterLast('.', "bin"))
        if (!f.exists()) {
            val bytes = core.media(sha) ?: return@withContext null
            f.writeBytes(bytes)
        }
        f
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
