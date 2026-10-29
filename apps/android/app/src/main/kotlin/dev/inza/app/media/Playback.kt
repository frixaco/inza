package dev.inza.app.media

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaPlayer
import dev.inza.app.core.MediaInfo
import dev.inza.cardview.model.MediaKind
import dev.inza.cardview.model.PlayItem
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.resume

/** A video on screen that [Playback] can play to its end. Called on the main thread. */
interface VideoHandle {
    /** Plays from the start. */
    fun start()
    fun pause()

    /** True once the video played to its end, or failed. */
    val ended: Boolean

    /** Where the video is now, in milliseconds. */
    val positionMs: Long

    /** The video's length, or null while it is not known. */
    val durationMs: Long?
}

/**
 * Plays [video] and returns when it ends, or when it stops moving for
 * [STALL_MS] (a broken file, a decoder that hangs, a learner who paused it),
 * or when it runs [END_SLACK_MS] past its length: autoplay never waits for
 * a video that does not end.
 */
internal suspend fun playToEnd(video: VideoHandle) {
    video.start()
    var elapsed = 0L
    var last = 0L
    var still = 0L
    while (!video.ended) {
        delay(POLL_MS)
        elapsed += POLL_MS
        val at = video.positionMs
        still = if (at == last) still + POLL_MS else 0
        last = at
        if (still >= STALL_MS) return
        video.durationMs?.let { if (elapsed >= it + END_SLACK_MS) return }
    }
}

internal const val POLL_MS = 100L
internal const val STALL_MS = 5_000L
internal const val END_SLACK_MS = 3_000L

/**
 * Plays a card's audio and video one item after another, in content order
 * (DECK_DESIGN §11 Rendering). Audio plays through [MediaPlayer]; a video
 * plays in its own view on the card, which registers a [VideoHandle] under
 * its slot key. Starting a new list stops the old one. Runs on the main
 * thread.
 */
class Playback(context: Context, private val media: MediaRepository, private val scope: CoroutineScope) {
    private val audio = context.getSystemService(AudioManager::class.java)
    private val attributes = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_MEDIA)
        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
        .build()
    private val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
        .setAudioAttributes(attributes)
        .build()

    private var job: Job? = null
    private val videos = MutableStateFlow<Map<String, VideoHandle>>(emptyMap())
    private val playingKey = MutableStateFlow<String?>(null)

    /** The slot key of the item playing now. */
    val playing: StateFlow<String?> = playingKey.asStateFlow()

    fun register(key: String, handle: VideoHandle) {
        videos.value += key to handle
    }

    fun unregister(key: String, handle: VideoHandle) {
        if (videos.value[key] === handle) videos.value -= key
    }

    /** Stops what plays and plays [items] in order. */
    fun play(items: List<PlayItem>, blobs: Map<String, MediaInfo>) {
        stop()
        if (items.isEmpty()) return
        job = scope.launch {
            audio?.requestAudioFocus(focus)
            try {
                for (item in items) {
                    val info = blobs[item.src] ?: continue
                    playingKey.value = item.key
                    when (item.kind) {
                        MediaKind.Video -> playVideo(item.key)
                        else -> media.file(info, item.src)?.let { playFile(it.absolutePath) }
                    }
                }
            } finally {
                playingKey.value = null
                audio?.abandonAudioFocusRequest(focus)
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        videos.value.values.forEach { it.pause() }
    }

    /** Waits a moment for the video's view (it may still be loading), then plays it through. */
    private suspend fun playVideo(key: String) {
        val handle = withTimeoutOrNull(VIDEO_WAIT_MS) {
            var h = videos.value[key]
            while (h == null) {
                delay(50)
                h = videos.value[key]
            }
            h
        } ?: return
        try {
            playToEnd(handle)
        } finally {
            handle.pause()
        }
    }

    private suspend fun playFile(path: String) = suspendCancellableCoroutine { cont ->
        val player = MediaPlayer()
        var released = false
        fun release() {
            if (!released) player.release()
            released = true
        }
        fun done() {
            release()
            if (cont.isActive) cont.resume(Unit)
        }
        // Cancellation comes on the main thread too (the scope is the UI's), so `released` needs no lock.
        cont.invokeOnCancellation { release() }
        try {
            player.setAudioAttributes(attributes)
            player.setDataSource(path)
            player.setOnPreparedListener { it.start() }
            player.setOnCompletionListener { done() }
            player.setOnErrorListener { _, _, _ -> done(); true }
            player.prepareAsync()
        } catch (e: Exception) {
            done()
        }
    }

    private companion object {
        const val VIDEO_WAIT_MS = 3_000L
    }
}
