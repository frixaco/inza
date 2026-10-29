package dev.inza.app.media

import dev.inza.app.core.Core
import dev.inza.app.core.MediaInfo
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/**
 * Media bytes for shown cards: this device's copy, or a download on demand
 * (SYNC §10) while signed in. A blob the server does not have yet gives
 * null, and the card keeps its placeholder.
 */
class MediaRepository(
    private val core: Core,
    private val fetch: suspend (sha256: String) -> ByteArray?,
    private val cacheDir: File,
) {
    val images = ImageCache()

    suspend fun bytes(info: MediaInfo): ByteArray? = try {
        core.media(info.sha256) ?: fetch(info.sha256)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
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
            partial.writeBytes(bytes)
            if (partial.renameTo(file)) file else null
        }
    }
}
