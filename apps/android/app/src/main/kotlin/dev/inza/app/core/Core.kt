package dev.inza.app.core

import android.content.Context
import dev.inza.cardview.MathEngine
import dev.inza.cardview.TypedComparer
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.model.TypedComparison
import dev.inza.ffi.AccountStore
import dev.inza.ffi.InzaException
import dev.inza.ffi.PreparedPackage
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.withContext
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject
import java.io.File

/**
 * The account on this device: the Rust core's [AccountStore] (one SQLite
 * database). Every call is blocking in the core, so each runs on one
 * background thread, in order.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class Core(private val store: AccountStore) {
    private val io: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(1)

    suspend fun <T> run(block: AccountStore.() -> T): T = withContext(io) { store.block() }

    private fun filter(deck: String?): String =
        if (deck == null) "{}" else buildJsonObject { putJsonArray("decks") { add(JsonPrimitive(deck)) } }.toString()

    private fun call(op: String, args: JsonObject = JsonObject(emptyMap())): String = store.call(op, args.toString())

    suspend fun decks(): List<DeckView> = run {
        AppJson.decodeFromString(ListSerializer(DeckView.serializer()), call("decks")).filter { it.status == "live" }
    }

    suspend fun queue(deck: String?): StudyQueue = run {
        AppJson.decodeFromString(StudyQueue.serializer(), studyQueue(filter(deck)))
    }

    suspend fun counts(deck: String?): DueCounts = queue(deck).counts

    suspend fun nextCard(deck: String?): String? = run { nextCard(filter(deck)) }

    suspend fun show(cardId: String, back: Boolean): ShownCard = run { decodeShown(renderCard(cardId, back)) }

    suspend fun previewAnswers(cardId: String): AllAnswers = run {
        AppJson.decodeFromString(AllAnswers.serializer(), previewAnswers(cardId))
    }

    suspend fun answer(cardId: String, grade: Int, durationMs: Long, deck: String?): AnswerResult = run {
        val ms = durationMs.coerceIn(0, 60L * 60 * 1000).toUInt()
        AppJson.decodeFromString(AnswerResult.serializer(), answer(cardId, grade.toUByte(), ms, filter(deck)))
    }

    suspend fun undo(): String = run { undo() }

    suspend fun undoLabel(): String? = run {
        AppJson.parseToJsonElement(call("undo_label")).let { (it as? JsonPrimitive)?.contentOrNull }
    }

    suspend fun prepareZip(bytes: ByteArray): PreparedPackage = withContext(io) { dev.inza.ffi.prepareImportZip(bytes) }

    suspend fun previewImport(pkg: PreparedPackage, choices: ImportChoicesState): ImportPreview = run {
        AppJson.decodeFromString(ImportPreview.serializer(), previewImport(pkg, choices.toJson()))
    }

    suspend fun applyImport(pkg: PreparedPackage, choices: ImportChoicesState): ImportReport = run {
        AppJson.decodeFromString(ImportReport.serializer(), applyImport(pkg, choices.toJson()))
    }

    suspend fun search(deck: String?, text: String?, state: String?, limit: Int = 500): List<CardRow> = run {
        val query = buildJsonObject {
            putJsonObject("query") {
                deck?.let { put("deck", it) }
                text?.takeIf { it.isNotBlank() }?.let { put("text", it) }
                state?.let { put("state", it) }
                put("limit", limit)
            }
        }
        AppJson.decodeFromString(ListSerializer(CardRow.serializer()), call("search", query))
    }

    suspend fun conflicts(): List<ConflictEntry> = run {
        AppJson.decodeFromString(ListSerializer(ConflictEntry.serializer()), call("conflicts", buildJsonObject { put("open_only", true) }))
    }

    /** Resolves a conflict with one side (`current` or `proposed`) for every field. */
    suspend fun resolveConflict(conflict: ConflictEntry, choice: String) = run {
        val args = buildJsonObject {
            put("id", conflict.id)
            putJsonObject("choices") {
                for (f in conflict.fields) putJsonObject(f.fieldId.toString()) { put("choice", choice) }
            }
        }
        call("resolve_conflict", args)
    }

    suspend fun userSettings(): JsonObject = run { AppJson.parseToJsonElement(call("user_settings")).jsonObject }

    suspend fun setTypedAnswers(on: Boolean) = run {
        val current = AppJson.parseToJsonElement(call("user_settings")).jsonObject
        val next = JsonObject(current + ("typed_answers" to JsonPrimitive(on)))
        call("set_user_settings", buildJsonObject { put("settings", next) })
    }

    suspend fun media(sha256: String): ByteArray? = run { getMedia(sha256) }

    suspend fun sync(http: dev.inza.ffi.HttpTransport): SyncResult = run {
        val s = sync(http)
        SyncResult(s.rounds.toInt(), s.done, s.backoff, s.blocked, s.unacked.toInt())
    }

    /** Media sync after [sync]: upload what the server lacks, then download per [download] (`none`, `due_soon`). */
    suspend fun syncMedia(http: dev.inza.ffi.HttpTransport, download: String): MediaSyncReport = run {
        val options = buildJsonObject { put("download", download) }.toString()
        AppJson.decodeFromString(MediaSyncReport.serializer(), syncMedia(http, options))
    }

    /** One blob on demand: local bytes, else a checked download; null while the server has no copy. */
    suspend fun fetchMedia(http: dev.inza.ffi.HttpTransport, sha256: String): ByteArray? = run { fetchMedia(http, sha256) }

    suspend fun mediaStatus(): MediaStatus = run { AppJson.decodeFromString(MediaStatus.serializer(), mediaStatus()) }

    companion object {
        fun open(context: Context): Core {
            val dir = File(context.filesDir, "account").apply { mkdirs() }
            return Core(AccountStore.open(File(dir, "inza.sqlite").absolutePath))
        }
    }
}

/** The core's MathML layout engine and its STIX Two Math font. */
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

/** The message of a core error for the learner (the core's `message`, not the binding's debug text). */
fun Throwable.userMessage(): String {
    if (this is InzaException.Failed) {
        val parsed = runCatching { AppJson.parseToJsonElement(json).jsonObject }.getOrNull()
        val problems = parsed?.get("problems")?.toString()?.takeIf { it != "null" }
        val text = parsed?.get("message")?.jsonPrimitive?.contentOrNull ?: detail
        return if (problems != null && kind == "deck") "$text\n${problemsText(parsed)}" else text
    }
    return message ?: javaClass.simpleName
}

private fun problemsText(error: JsonObject): String =
    (error["problems"] as? kotlinx.serialization.json.JsonArray).orEmpty().take(8).joinToString("\n") { p ->
        val o = p as? JsonObject ?: return@joinToString p.toString()
        listOfNotNull(
            o["file"]?.jsonPrimitive?.contentOrNull,
            o["note"]?.jsonPrimitive?.contentOrNull,
            o["message"]?.jsonPrimitive?.contentOrNull,
        ).joinToString(" · ").ifEmpty { o.toString() }
    }
