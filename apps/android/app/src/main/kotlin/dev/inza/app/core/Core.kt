package dev.inza.app.core

import androidx.tracing.trace
import dev.inza.cardview.MathEngine
import dev.inza.cardview.TypedComparer
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.model.TypedComparison
import dev.inza.ffi.AccountStoreInterface
import dev.inza.ffi.PreparedPackage
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject

/**
 * The account on this device, through the Rust core's [AccountStoreInterface]
 * (one SQLite connection). Core calls block, so they run on one background
 * thread, in order.
 *
 * Every write goes through this class, which bumps [changes] after it; screens
 * reload on [changes] instead of being told by whoever wrote. The sync worker
 * has its own connection and reports its pulls with [remoteChanged].
 */
class Core(
    private val store: AccountStoreInterface,
    private val thread: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1),
    /** Runs after a core call that took long ([NativeMemory.release] in the app). */
    private val afterSlowCall: () -> Unit = {},
) {
    private val revision = MutableStateFlow(0L)

    /** Increases after every change to the account, local or pulled. */
    val changes: StateFlow<Long> = revision.asStateFlow()

    /** Called after each local write; the sync worker debounces on it. */
    @Volatile var onLocalChange: () -> Unit = {}

    /** The pulled events of a sync changed the account. */
    fun remoteChanged() {
        revision.value++
    }

    /**
     * Runs one core call: a trace section `core.<name>` (the benchmarks
     * measure these), then [afterSlowCall] when it took long, since a slow
     * call read much of the collection.
     */
    private fun <T> timed(name: String, run: () -> T): T {
        val start = System.nanoTime()
        val result = trace("core.$name", run)
        if (System.nanoTime() - start >= SLOW_CALL_NS) afterSlowCall()
        return result
    }

    private suspend fun <T> read(name: String, block: AccountStoreInterface.() -> T): T =
        withContext(thread) { timed(name) { store.block() } }

    /**
     * A write, and then the news of it. A write that started finishes and
     * is announced even when the screen that asked for it goes away
     * meanwhile (a recreated activity during an import): screens reload and
     * sync sends it.
     */
    private suspend fun <T> write(name: String, block: AccountStoreInterface.() -> T): T = withContext(thread + NonCancellable) {
        timed(name) { store.block() }.also {
            revision.value++
            onLocalChange()
        }
    }

    private fun AccountStoreInterface.op(name: String, args: JsonObject = JsonObject(emptyMap())): String =
        call(name, args.toString())

    private fun <T> decode(serializer: KSerializer<T>, json: String): T = AppJson.decodeFromString(serializer, json)

    private fun filter(deck: String?): String =
        if (deck == null) "{}" else buildJsonObject { putJsonArray("decks") { add(JsonPrimitive(deck)) } }.toString()

    private fun cards(ids: List<String>) = buildJsonObject { put("cards", JsonArray(ids.map(::JsonPrimitive))) }

    // ── Decks ──────────────────────────────────────────────────────────

    suspend fun decks(): List<DeckView> = read("decks") { liveDecks() }

    private fun AccountStoreInterface.liveDecks(): List<DeckView> =
        decode(ListSerializer(DeckView.serializer()), op("decks")).filter { it.status == RecordStatus.Live }

    suspend fun deck(id: String): DeckView = read("deck") { decode(DeckView.serializer(), op("deck", buildJsonObject { put("id", id) })) }

    /**
     * Every live deck with its own counts, and the counts of all decks
     * together (which user-wide limits can make smaller than the sum).
     */
    suspend fun summaries(): Pair<List<DeckSummary>, DueCounts> = read("summaries") {
        // One read of the records for every deck, not one queue per deck.
        val counts = decode(ListSerializer(DeckCounts.serializer()), op("deck_counts")).associate { it.deckId to it.counts }
        val decks = liveDecks().map { DeckSummary(it, counts[it.id] ?: DueCounts()) }
        decks to queueOf(null).counts
    }

    suspend fun deleteDeck(id: String) = write("deleteDeck") { op("delete_deck", buildJsonObject { put("id", id) }) }

    /**
     * Gives the deck its own preset, starting from [from], and returns it.
     * A preset ID is an ID in the deck format (no `:`), so the deck's own
     * preset is `deck-<deck id>`, as on desktop.
     */
    suspend fun separatePreset(deck: DeckView, from: PresetView): PresetView = write("separatePreset") {
        val own = from.copy(id = "deck-${deck.id}", name = deck.title)
        op("set_preset", buildJsonObject { put("preset", AppJson.encodeToJsonElement(PresetView.serializer(), own)) })
        op("edit_deck", buildJsonObject {
            put("id", deck.id)
            putJsonObject("edit") { put("preset", own.id) }
        })
        own
    }

    // ── Study ──────────────────────────────────────────────────────────

    private fun AccountStoreInterface.queueOf(deck: String?): StudyQueue = decode(StudyQueue.serializer(), studyQueue(filter(deck)))

    suspend fun queue(deck: String?): StudyQueue = read("queue") { queueOf(deck) }

    /**
     * The queue and the card to show now from it (sched `next_card`), from
     * one queue build. The entry is null when nothing is due within the
     * learn-ahead limit.
     */
    suspend fun next(deck: String?): Pair<StudyQueue, QueueEntry?> = read("next") {
        val n = decode(StudyNext.serializer(), studyNext(filter(deck)))
        n.queue to n.next
    }

    suspend fun show(cardId: String, back: Boolean): ShownCard = read("show") { decodeShown(renderCard(cardId, back)) }

    suspend fun previewAnswers(cardId: String): AllAnswers = read("previewAnswers") { decode(AllAnswers.serializer(), previewAnswers(cardId)) }

    suspend fun answer(cardId: String, grade: Grade, durationMs: Long, deck: String?): AnswerResult = write("answer") {
        val ms = durationMs.coerceIn(0, MAX_ANSWER_MS).toUInt()
        decode(AnswerResult.serializer(), answer(cardId, grade.number.toUByte(), ms, filter(deck)))
    }

    /**
     * Undoes this connection's last operation (`undo_own`) and returns its
     * label, such as `Answer`. Only the screens write on this connection.
     * When another connection committed after it, nothing changes and the
     * error has the kind [UNDO_BLOCKED].
     */
    suspend fun undo(): String = write("undo") { undoOwn() }

    /** The label of the operation [undo] would undo, or null when it would refuse. */
    suspend fun undoLabel(): String? = read("undoLabel") {
        (AppJson.parseToJsonElement(op("own_undo_label")) as? JsonPrimitive)?.takeIf { it.isString }?.content
    }

    suspend fun suspendCards(ids: List<String>, suspended: Boolean) = write("suspendCards") {
        op("suspend", JsonObject(cards(ids) + ("suspended" to JsonPrimitive(suspended))))
    }

    suspend fun bury(ids: List<String>) = write("bury") { op("bury", cards(ids)) }

    suspend fun unbury(ids: List<String>) = write("unbury") { op("unbury", cards(ids)) }

    /** Makes the cards new again; their review history stays. [resetCounts] also zeroes their review and lapse counts. */
    suspend fun forget(ids: List<String>, resetCounts: Boolean = false) = write("forget") {
        op("forget", JsonObject(cards(ids) + ("reset_counts" to JsonPrimitive(resetCounts))))
    }

    /** Makes the cards due in [minDays]..[maxDays] days (0 is today); [resetInterval] also sets the interval to that delay. */
    suspend fun setDue(ids: List<String>, minDays: Int, maxDays: Int, resetInterval: Boolean) = write("setDue") {
        op("set_due", JsonObject(cards(ids) + ("spec" to buildJsonObject {
            put("min_days", minDays)
            put("max_days", maxDays)
            put("reset_interval", resetInterval)
        })))
    }

    /** Gives new cards the positions [start], [start] + [step], … (0-based), shuffled when [randomize]. */
    suspend fun reposition(ids: List<String>, start: Int, step: Int, randomize: Boolean, shiftExisting: Boolean) = write("reposition") {
        op("reposition", JsonObject(cards(ids) + ("spec" to buildJsonObject {
            put("start", start)
            put("step", step)
            put("randomize", randomize)
            put("seed", kotlin.random.Random.nextLong(0, 1L shl 32))
            put("shift_existing", shiftExisting)
        })))
    }

    // ── Notes and browsing ─────────────────────────────────────────────

    suspend fun search(query: SearchQuery): SearchPage = read("search") {
        val args = buildJsonObject { put("query", AppJson.encodeToJsonElement(SearchQuery.serializer(), query)) }
        decode(SearchPage.serializer(), op("search", args))
    }

    suspend fun note(key: String): NoteView = read("note") { decode(NoteView.serializer(), op("note", buildJsonObject { put("key", key) })) }

    /** Saves a note in the deck format; validation problems come back as an error of kind `deck`. */
    suspend fun editNote(key: String, note: JsonObject) = write("editNote") {
        op("edit_note", buildJsonObject {
            put("key", key)
            put("note", note)
        })
    }

    suspend fun deleteNote(key: String) = write("deleteNote") { op("delete_note", buildJsonObject { put("key", key) }) }

    /** Moves the note to the archive: its cards keep their history and leave study (DECK_DESIGN §11 Cards). */
    suspend fun archiveNote(key: String) = write("archiveNote") { op("archive_note", buildJsonObject { put("key", key) }) }

    suspend fun restoreNote(key: String) = write("restoreNote") { op("restore_note", buildJsonObject { put("key", key) }) }

    /** The note's cards, in card order. */
    suspend fun noteCards(key: String): List<NoteCard> = read("noteCards") {
        decode(ListSerializer(NoteCard.serializer()), op("note_cards", buildJsonObject { put("key", key) }))
    }

    suspend fun stats(deck: String?, days: Int): Stats = read("stats") {
        val args = AppJson.parseToJsonElement(filter(deck)).let { buildJsonObject { put("filter", it); put("days", days) } }
        decode(Stats.serializer(), op("stats", args))
    }

    // ── Settings ───────────────────────────────────────────────────────

    suspend fun deckPreset(deckId: String): PresetView = read("deckPreset") {
        decode(PresetView.serializer(), op("deck_preset", buildJsonObject { put("id", deckId) }))
    }

    suspend fun setPreset(preset: PresetView) = write("setPreset") {
        op("set_preset", buildJsonObject { put("preset", AppJson.encodeToJsonElement(PresetView.serializer(), preset)) })
    }

    /** Trains FSRS parameters for the preset on this device's review history. */
    suspend fun optimize(presetId: String): OptimizeResult = write("optimize") {
        decode(OptimizeResult.serializer(), op("optimize", buildJsonObject { put("preset", presetId) }))
    }

    suspend fun userSettings(): UserSettingsView = read("userSettings") { decode(UserSettingsView.serializer(), op("user_settings")) }

    suspend fun setUserSettings(view: UserSettingsView) = write("setUserSettings") {
        op("set_user_settings", buildJsonObject { put("settings", AppJson.encodeToJsonElement(UserSettingsView.serializer(), view)) })
    }

    // ── Sync issues ────────────────────────────────────────────────────

    suspend fun issues(): SyncIssues = read("issues") { decode(SyncIssues.serializer(), op("issues")) }

    /** Settles each field as chosen (SYNC_DESIGN §6.2); [restore] brings back a deleted record with its edit. */
    suspend fun resolveConflict(conflict: Conflict, choices: Map<Int, FieldChoice>, restore: Boolean = false) = write("resolveConflict") {
        op("resolve_conflict", buildJsonObject {
            put("id", conflict.id)
            putJsonObject("choices") {
                for ((field, choice) in choices) {
                    putJsonObject(field.toString()) {
                        when (choice) {
                            FieldChoice.Current -> put("choice", "current")
                            FieldChoice.Proposed -> put("choice", "proposed")
                            is FieldChoice.Value -> {
                                put("choice", "value")
                                put("value", choice.value)
                            }
                        }
                    }
                }
            }
            put("restore", restore)
        })
    }

    // ── Import ─────────────────────────────────────────────────────────

    /** Reads and validates a package file. Nothing is written. */
    suspend fun prepareImport(path: String): PreparedPackage = withContext(Dispatchers.IO) { dev.inza.ffi.prepareImport(path) }

    suspend fun previewImport(pkg: PreparedPackage, choices: ImportChoices): ImportPreview = read("previewImport") {
        decode(ImportPreview.serializer(), previewImport(pkg, choices.toJson()))
    }

    /** Applies the import in one transaction. */
    suspend fun applyImport(pkg: PreparedPackage, choices: ImportChoices): ImportReport = write("applyImport") {
        decode(ImportReport.serializer(), applyImport(pkg, choices.toJson()))
    }

    // ── Media ──────────────────────────────────────────────────────────

    suspend fun media(sha256: String): ByteArray? = read("media") { getMedia(sha256) }

    suspend fun mediaStatus(): MediaStatus = read("mediaStatus") { decode(MediaStatus.serializer(), mediaStatus()) }

    companion object {
        /** A learner who leaves a card open is not slower at it: an hour is the most one answer counts. */
        const val MAX_ANSWER_MS = 60L * 60 * 1000

        /** A core call this slow read much of the collection. */
        private const val SLOW_CALL_NS = 100_000_000L
    }
}

/** The core's MathML layout engine and its OpenType MATH font. */
object CoreMathEngine : MathEngine {
    override fun layout(mathml: String, fontSizePx: Float): String? =
        runCatching { dev.inza.ffi.mathLayout(mathml, fontSizePx) }.getOrNull()

    override fun fontBytes(): ByteArray = dev.inza.ffi.mathFont()
}

/** Typed answers compared by the core (`compare_typed`). */
object CoreTypedComparer : TypedComparer {
    override fun compare(typed: String, expected: String): TypedComparison =
        CardJson.decodeFromString(TypedComparison.serializer(), dev.inza.ffi.compareTyped(typed, expected))
}
