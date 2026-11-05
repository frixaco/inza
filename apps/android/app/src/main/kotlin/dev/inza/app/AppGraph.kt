package dev.inza.app

import android.app.Application
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import dev.inza.app.account.Account
import dev.inza.app.account.SignIn
import dev.inza.app.core.Core
import dev.inza.app.core.CoreMathEngine
import dev.inza.app.core.CoreTypedComparer
import dev.inza.app.core.DayWatch
import dev.inza.app.core.NativeMemory
import dev.inza.app.media.MediaRepository
import dev.inza.app.media.Playback
import dev.inza.app.sync.SharedHttp
import dev.inza.app.sync.SyncController
import dev.inza.app.ui.Nav
import dev.inza.app.ui.Route
import dev.inza.cardview.CardViewHooks
import dev.inza.cardview.GlyphMathPainter
import dev.inza.cardview.MathPainter
import dev.inza.ffi.AccountStore
import androidx.tracing.trace
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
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

    // The screens share one connection, so the core's study index is in memory once. Sync has its
    // own, and so do transfers (media downloads, exports); the index reads the account again after
    // their commits. Only the screens' connection writes undoable changes (Core.undo).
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
    private val transfers by lazy { open() }
    private val cacheDir = context.cacheDir
    val media = MediaRepository(
        core = core,
        download = { sha256 ->
            sync.mediaTransport()?.let { http ->
                try {
                    transfers.fetchMedia(http, sha256)
                } finally {
                    sync.mediaReplied(http)
                }
            }
        },
        scope = scope,
        cacheDir = context.cacheDir,
    )
    val playback = Playback(context, media, scope)

    /** Screens read again when a new study day starts while they are open. */
    val day = DayWatch(core, scope)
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

    // Midnight, a new time zone, or a clock set by hand or by the network.
    private val time = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = day.changed()
    }
    private val appContext = context.applicationContext

    init {
        sync.start()
        day.start()
        connectivity?.registerDefaultNetworkCallback(network)
        val times = IntentFilter().apply {
            addAction(Intent.ACTION_TIME_CHANGED)
            addAction(Intent.ACTION_TIMEZONE_CHANGED)
            addAction(Intent.ACTION_DATE_CHANGED)
        }
        appContext.registerReceiver(time, times)
    }

    /**
     * Writes the deck's package to a temporary file, streaming its media
     * from the store, hands the file to [deliver], and deletes it. It runs
     * on the transfer connection, so study goes on during a large export.
     */
    suspend fun export(deckId: String, includePersonal: Boolean, deliver: (File) -> Unit) = withContext(Dispatchers.IO) {
        val file = File(cacheDir, "export/${System.nanoTime()}.zip").apply { parentFile?.mkdirs() }
        try {
            trace("core.exportZipFile") { transfers.exportZipFile(deckId, includePersonal, file.absolutePath) }
            deliver(file)
        } finally {
            file.delete()
        }
    }

    /** Stops sync and playback and closes the database. */
    fun close() {
        connectivity?.unregisterNetworkCallback(network)
        appContext.unregisterReceiver(time)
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
    private var watching = false

    override fun onCreate() {
        super.onCreate()
        NativeMemory.enable()
    }

    /**
     * The graph of the open database, or why it could not be opened (the
     * native core failed to load, a full disk, a damaged database). A
     * failure is not kept: the next use opens the database again, since
     * its cause may be gone by then.
     */
    val graph: Result<AppGraph>
        get() = current.value?.takeIf { it.isSuccess } ?: synchronized(this) {
            current.value?.takeIf { it.isSuccess } ?: open().also {
                current.value = it
                if (!watching) {
                    watching = true
                    watchSessions()
                }
            }
        }

    /** The graph as it changes: a sign-in to another account opens that account's database. */
    val graphs: StateFlow<Result<AppGraph>?> = current.asStateFlow()

    /** Tries again to open the database that could not be opened. */
    fun reopen() {
        graph
    }

    /**
     * Moves the account's damaged database aside, unchanged, with its -wal
     * and -shm files, and opens an empty one in its place. Sync brings back
     * what this device synced.
     */
    fun startOver() = synchronized(this) {
        val old = current.value?.getOrNull()
        val name = old?.database ?: account.databaseName()
        old?.close()
        val dir = File(filesDir, "account")
        val aside = "$name.damaged-${System.currentTimeMillis()}"
        for (suffix in listOf("", "-wal", "-shm")) {
            File(dir, name + suffix).takeIf { it.exists() }?.renameTo(File(dir, aside + suffix))
        }
        current.value = open().onSuccess { it.sync.syncNow() }
    }

    /** The activity is visible (sync's foreground). */
    fun setForeground(on: Boolean) {
        foreground = on
        graph.getOrNull()?.let {
            it.sync.setForeground(on)
            if (on) it.day.check()
        }
    }

    private fun open(): Result<AppGraph> = runCatching { AppGraph(this, account) }.onSuccess { if (foreground) it.sync.setForeground(true) }

    private fun watchSessions() {
        MainScope().launch {
            account.session.collect {
                val old = current.value?.getOrNull() ?: return@collect
                if (account.databaseName() == old.database) return@collect
                val next = open()
                next.getOrNull()?.let { g ->
                    // The learner signed in from the settings: stay there.
                    if (old.nav.top == Route.Settings) g.nav.push(Route.Settings)
                    g.sync.syncNow()
                }
                current.value = next
                old.close()
            }
        }
    }
}
