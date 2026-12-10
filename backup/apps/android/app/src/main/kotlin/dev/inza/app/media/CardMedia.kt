package dev.inza.app.media

import android.widget.ImageView
import android.widget.VideoView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import dev.inza.app.core.MediaInfo
import dev.inza.cardview.MediaRenderer
import dev.inza.cardview.model.MediaKind
import dev.inza.cardview.model.MediaSlot
import dev.inza.cardview.model.OcclusionNode
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/** A blob on its way to the screen: still loading, not on this device (or not decodable), or ready. */
private sealed interface Fetched<out T> {
    data object Loading : Fetched<Nothing>
    data object Missing : Fetched<Nothing>
    data class Ready<T>(val value: T) : Fetched<T>
}

/**
 * The media of one shown card, drawn from the media store (or downloaded
 * on demand). [retry] changes after each sync, so a blob that was not on
 * the server yet is asked for again.
 */
class CardMediaRenderer(
    private val media: MediaRepository,
    private val blobs: Map<String, MediaInfo>,
    private val playback: Playback,
    private val retry: Long,
) : MediaRenderer {
    @Composable
    private fun rememberImage(src: String): Fetched<DecodedImage> {
        val info = blobs[src]
        val cached = info?.let { media.images[it.sha256] }
        val state by produceState<Fetched<DecodedImage>>(
            if (cached != null) Fetched.Ready(DecodedImage.Still(cached)) else Fetched.Loading,
            info?.sha256,
            retry,
        ) {
            if (info == null) {
                value = Fetched.Missing
                return@produceState
            }
            if (value is Fetched.Ready) return@produceState
            val bytes = media.bytes(info)
            val image = bytes?.let { withContext(Dispatchers.Default) { ImageDecoding.decode(it) } }
            if (image is DecodedImage.Still) media.images.put(info.sha256, image.bitmap)
            value = if (image == null) Fetched.Missing else Fetched.Ready(image)
        }
        return state
    }

    @Composable
    override fun Visual(slot: MediaSlot, modifier: Modifier) {
        val shape = RoundedCornerShape(InzaTokens.r3)
        Box(modifier.clip(shape), contentAlignment = Alignment.Center) {
            when (slot.kind) {
                MediaKind.Video -> VideoSlot(slot)
                else -> when (val image = rememberImage(slot.src)) {
                    Fetched.Loading -> Pending(null)
                    Fetched.Missing -> Pending(slot.alt)
                    // The slot carries the alt text (cardview MediaView); the picture adds no second copy.
                    is Fetched.Ready -> ImageContent(image.value, ContentScale.Fit)
                }
            }
        }
    }

    @Composable
    override fun OcclusionImage(node: OcclusionNode, modifier: Modifier) {
        Box(modifier) {
            when (val image = rememberImage(node.src)) {
                Fetched.Loading -> Pending(null)
                Fetched.Missing -> Pending(node.alt)
                // The masks are placed in the image's natural pixels, so the picture fills the box exactly.
                is Fetched.Ready -> ImageContent(image.value, ContentScale.FillBounds)
            }
        }
    }

    @Composable
    private fun VideoSlot(slot: MediaSlot) {
        val info = blobs[slot.src]
        val file by produceState<Fetched<File>>(Fetched.Loading, info?.sha256, retry) {
            value = info?.let { media.file(it, slot.src) }?.let { Fetched.Ready(it) } ?: Fetched.Missing
        }
        when (val f = file) {
            Fetched.Loading -> Pending(null)
            Fetched.Missing -> Pending(slot.label)
            is Fetched.Ready -> NativeVideo(slot.key, f.value)
        }
    }

    /** A native video view; a tap plays or pauses. Autoplay reaches it through [Playback]. */
    @Composable
    private fun NativeVideo(key: String, file: File) {
        var view by remember { mutableStateOf<VideoView?>(null) }
        AndroidView(
            factory = { context ->
                VideoView(context).apply {
                    setVideoPath(file.absolutePath)
                    setOnPreparedListener { it.isLooping = false; seekTo(1) }
                    setOnClickListener { if (isPlaying) pause() else start() }
                    view = this
                }
            },
            modifier = Modifier.fillMaxSize(),
            // Only here: the registration below can restart while the view stays, and a
            // stopped VideoView never plays again.
            onRelease = { it.stopPlayback() },
        )
        DisposableEffect(view) {
            val v = view ?: return@DisposableEffect onDispose {}
            var done = false
            v.setOnCompletionListener { done = true }
            v.setOnErrorListener { _, _, _ -> done = true; true }
            val handle = object : VideoHandle {
                override fun start() {
                    done = false
                    v.seekTo(0)
                    v.start()
                }

                override fun pause() = v.pause()
                override val ended: Boolean get() = done
                override val positionMs: Long get() = v.currentPosition.toLong()
                override val durationMs: Long? get() = v.duration.takeIf { it > 0 }?.toLong()
            }
            playback.register(key, handle)
            onDispose { playback.unregister(key, handle) }
        }
    }
}

@Composable
private fun ImageContent(image: DecodedImage, scale: ContentScale) {
    when (image) {
        is DecodedImage.Still -> {
            val bitmap = remember(image) { image.bitmap.asImageBitmap() }
            Image(bitmap, contentDescription = null, modifier = Modifier.fillMaxSize(), contentScale = scale)
        }
        is DecodedImage.Animated -> AndroidView(
            factory = { context ->
                ImageView(context).apply {
                    scaleType = if (scale == ContentScale.FillBounds) ImageView.ScaleType.FIT_XY else ImageView.ScaleType.FIT_CENTER
                    importantForAccessibility = android.view.View.IMPORTANT_FOR_ACCESSIBILITY_NO
                    setImageDrawable(image.drawable)
                    image.drawable.start()
                }
            },
            modifier = Modifier.fillMaxSize(),
        )
    }
}

/** Where a picture or video goes while it loads, or when this device does not have it yet. */
@Composable
private fun Pending(caption: String?) {
    val colors = LocalInzaColors.current
    Box(
        Modifier
            .fillMaxSize()
            .background(colors.sunk)
            .border(1.dp, colors.line, RoundedCornerShape(InzaTokens.r3)),
        contentAlignment = Alignment.Center,
    ) {
        if (caption != null) {
            Column(Modifier.padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                BasicText(
                    caption,
                    // The slot around it already says this to accessibility services.
                    Modifier.clearAndSetSemantics {},
                    style = TextStyle(fontFamily = InzaFonts.ui, fontSize = 14.sp, lineHeight = 20.sp, color = colors.ink2, textAlign = TextAlign.Center),
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
                BasicText(
                    "Not on this device yet",
                    style = TextStyle(fontFamily = InzaFonts.ui, fontSize = 13.sp, lineHeight = 18.sp, color = colors.ink3, textAlign = TextAlign.Center),
                )
            }
        }
    }
}
