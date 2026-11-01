package dev.inza.app.media

import dev.inza.app.core.Core
import dev.inza.app.core.MediaInfo
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Media bytes for shown cards: this device's copy, or a download on demand
 * (SYNC §10) while signed in. A blob the server does not have yet, or a
 * failed download, gives null, and the card keeps its placeholder.
 *
 * Concurrent requests for one blob share one [download], which runs in
 * [scope]: a caller that goes away (the card changed) does not cancel it
 * for the others.
 */
class MediaRepository(
    private val core: Core,
    private val download: suspend (sha256: String) -> ByteArray?,
    private val scope: CoroutineScope,
    private val cacheDir: File,
) {
    val images = ImageCache()
    private val downloads = Dispatchers.IO.limitedParallelism(1)
    private val inFlight = HashMap<String, Deferred<ByteArray?>>()

    suspend fun bytes(info: MediaInfo): ByteArray? = try {
        core.media(info.sha256) ?: fetch(info.sha256)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }

    private suspend fun fetch(sha256: String): ByteArray? {
        val shared = synchronized(inFlight) {
            inFlight.getOrPut(sha256) {
                scope.async(downloads, start = CoroutineStart.LAZY) {
                    try {
                        download(sha256)
                    } finally {
                        synchronized(inFlight) { inFlight.remove(sha256) }
                    }
                }
            }
        }
        shared.start()
        return shared.await()
    }

    /**
     * The blob as a file for the platform's players, which read files. The
     * name keeps the asset's extension, which MediaPlayer uses to pick a
     * demuxer for some formats.
     */
    suspend fun file(info: MediaInfo, src: String): File? {
        val dir = File(cacheDir, "media").apply { mkdirs() }
        val file = File(dir, info.sha256 + "." + src.substringAfterLast('.', "bin").lowercase())
        if (file.exists()) return file
        val bytes = bytes(info) ?: return null
        return withContext(Dispatchers.IO) {
            val partial = File(dir, file.name + ".part")
            // A full disk keeps the placeholder; it must not end the app (playback runs in the app's scope).
            try {
                partial.writeBytes(bytes)
                if (partial.renameTo(file)) file else null
            } catch (e: java.io.IOException) {
                partial.delete()
                null
            }
        }
    }
}
