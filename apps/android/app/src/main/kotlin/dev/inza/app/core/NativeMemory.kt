package dev.inza.app.core

import androidx.tracing.trace
import com.sun.jna.Function
import com.sun.jna.NativeLibrary

/**
 * Gives native memory that the core freed back to the system.
 *
 * Many core calls read every card of the collection (the study queue, the
 * deck counts, a search), so one call allocates up to a few hundred
 * megabytes and frees them again. Android's allocator keeps freed pages for
 * later by default, so at 30 000 notes the app held over 800 MB of native
 * memory that nothing used. [enable] lets the allocator return free pages
 * after a second; [release] returns them at once, after a slow call.
 */
object NativeMemory {
    // bionic malloc.h
    private const val M_DECAY_TIME = -100
    private const val M_PURGE = -101

    /** bionic's `mallopt`; null where the C library has none (unit tests on the host). */
    private val mallopt: Function? by lazy {
        runCatching { NativeLibrary.getInstance("c").getFunction("mallopt") }.getOrNull()
    }

    fun enable() {
        mallopt?.invokeInt(arrayOf(M_DECAY_TIME, 1))
    }

    fun release() {
        val f = mallopt ?: return
        trace("native.release") { f.invokeInt(arrayOf(M_PURGE, 0)) }
    }
}
