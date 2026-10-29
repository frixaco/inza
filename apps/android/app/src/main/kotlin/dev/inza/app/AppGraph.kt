package dev.inza.app

import android.app.Application
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.core.Core
import dev.inza.app.core.CoreMathEngine
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.media.MediaRepository
import dev.inza.app.media.Playback
import dev.inza.app.sync.SharedHttp
import dev.inza.app.sync.SyncController
import dev.inza.app.ui.Nav
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.GlyphMathPainter
import dev.inza.cardview.MathPainter
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import java.io.File

/**
 * Everything the app shares for the life of the process: the account
 * database, sign-in, sync, media, and the math painter. One per process,
 * so a recreated activity keeps sync running and the caches warm.
 */
class AppGraph(context: Context, val scope: CoroutineScope) {
    // [scope] lives as long as the process: work that must finish after its screen or dialog
    // closes (an export after the save dialog, an Undo in the notice bar) runs in it.
    private val database = File(context.filesDir, "account/inza.sqlite").apply { parentFile?.mkdirs() }

    private fun open() = AccountStore.open(database.absolutePath)

    val account = Account(context)
    val core = Core(open())
    val signIn = SignIn(account, SharedHttp, BuildConfig.OAUTH_CLIENT_ID)
    val sync = SyncController(
        core = core,
        account = account,
        signIn = signIn,
        syncStore = lazy { open() },
        mediaStore = lazy { open() },
        unmetered = { unmetered(context) },
        scope = scope,
    )
    val media = MediaRepository(core, sync::fetchMedia, context.cacheDir)
    val playback = Playback(context, media, scope)
    val math: MathPainter = GlyphMathPainter(CoreMathEngine)

    /** The screens; they outlive a recreated activity. */
    val nav = Nav()

    /** Painter hooks for cards outside study (browse, gallery): no playback. */
    val previewHooks = CardViewHooks(math = math, comparer = CoreTypedComparer)

    init {
        sync.start()
        // A network coming back is a sync trigger (SYNC §8.8).
        context.getSystemService(ConnectivityManager::class.java)?.registerDefaultNetworkCallback(
            object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) = sync.syncNow()
            },
        )
    }

    private fun unmetered(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }
}

class InzaApplication : Application() {
    /** The graph, or why the account could not be opened (the native core failed to load, a broken database). */
    val graph: Result<AppGraph> by lazy { runCatching { AppGraph(this, MainScope()) } }
}
