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
import dev.inza.app.core.NativeMemory
import dev.inza.app.media.MediaRepository
import dev.inza.app.media.Playback
import dev.inza.app.sync.OkHttpTransport
import dev.inza.app.sync.SharedHttp
import dev.inza.app.sync.SyncController
import dev.inza.app.ui.Nav
import dev.inza.app.ui.Route
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.GlyphMathPainter
import dev.inza.cardview.MathPainter
import dev.inza.ffi.AccountStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import java.io.File

/**
 * Everything the app shares while one account database is open: the
 * database, sign-in, sync, media, and the math painter. One per process
 * and database, so a recreated activity keeps sync running and the caches
 * warm; signing in to another account opens that account's database in a
 * new graph ([InzaApplication]).
 */
class AppGraph(context: Context, val account: Account) {
    /** Lives as long as this graph: work that must finish after its screen or dialog closes (an export, an Undo) runs in it. */
    val scope: CoroutineScope = MainScope()

    /** The database file of this graph ([Account.databaseName]). */
    val database: String = account.databaseName()
    private val file = File(context.filesDir, "account/$database").apply { parentFile?.mkdirs() }
    private val stores = mutableListOf<AccountStore>()

    private fun open() = AccountStore.open(file.absolutePath).also { synchronized(stores) { stores += it } }

    // The screens share one connection, so the core's study index is in memory once. Sync and
    // media downloads have their own; the index reads the account again after their commits.
    val core = Core(open(), afterSlowCall = NativeMemory::release)
    val signIn = SignIn(account, SharedHttp, BuildConfig.OAUTH_CLIENT_ID)
    val sync = SyncController(
        core = core,
        account = account,
        database = database,
        signIn = signIn,
        syncStore = lazy { open() },
        unmetered = { unmetered(context) },
        scope = scope,
    )
    private val mediaStore by lazy { open() }
    val media = MediaRepository(
        core = core,
        download = { sha256 -> signIn.accessToken()?.let { mediaStore.fetchMedia(OkHttpTransport(account.serverUrl, it), sha256) } },
        scope = scope,
        cacheDir = context.cacheDir,
    )
    val playback = Playback(context, media, scope)
    val math: MathPainter = GlyphMathPainter(CoreMathEngine)

    /** The screens; they outlive a recreated activity. */
    val nav = Nav()

    /** Painter hooks for cards outside study (browse, gallery): no playback. */
    val previewHooks = CardViewHooks(math = math, comparer = CoreTypedComparer)

    private val connectivity = context.getSystemService(ConnectivityManager::class.java)

    // A network coming back is a sync trigger (SYNC §8.8).
    private val network = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = sync.syncNow()
    }

    init {
        sync.start()
        connectivity?.registerDefaultNetworkCallback(network)
    }

    /** Stops sync and playback and closes the database. */
    fun close() {
        connectivity?.unregisterNetworkCallback(network)
        playback.stop()
        scope.cancel()
        synchronized(stores) { stores.forEach { it.close() } }
    }

    private fun unmetered(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
    }
}

class InzaApplication : Application() {
    private val account by lazy { Account(this) }
    private val current = MutableStateFlow<Result<AppGraph>?>(null)
    private var foreground = false

    override fun onCreate() {
        super.onCreate()
        NativeMemory.enable()
    }

    /** The graph of the open database, or why it could not be opened (the native core failed to load, a broken database). */
    val graph: Result<AppGraph>
        get() = current.value ?: synchronized(this) {
            current.value ?: open().also {
                current.value = it
                watchSessions()
            }
        }

    /** The graph as it changes: a sign-in to another account opens that account's database. */
    val graphs: StateFlow<Result<AppGraph>?> get() = graph.let { current.asStateFlow() }

    /** The activity is visible (sync's foreground). */
    fun setForeground(on: Boolean) {
        foreground = on
        graph.getOrNull()?.sync?.setForeground(on)
    }

    private fun open(): Result<AppGraph> = runCatching { AppGraph(this, account) }

    private fun watchSessions() {
        MainScope().launch {
            account.session.collect {
                val old = current.value?.getOrNull() ?: return@collect
                if (account.databaseName() == old.database) return@collect
                val next = open()
                next.getOrNull()?.let { g ->
                    // The learner signed in from the settings: stay there.
                    if (old.nav.top == Route.Settings) g.nav.push(Route.Settings)
                    if (foreground) g.sync.setForeground(true)
                    g.sync.syncNow()
                }
                current.value = next
                old.close()
            }
        }
    }
}
