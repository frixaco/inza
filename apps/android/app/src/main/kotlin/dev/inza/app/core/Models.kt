package dev.inza.app.core

import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlin.math.roundToInt

// The parts of the core's serde JSON (crates/core, crates/sched) the app
// reads. Lenient: the app reads what it shows. The card tree itself goes
// through the painter's strict decoder.

val AppJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
}

@Serializable
data class DeckView(
    val id: String,
    val title: String,
    val description: String? = null,
    val language: String? = null,
    @SerialName("package_id") val packageId: String? = null,
    val status: String = "live",
)

@Serializable
data class DueCounts(val new: Int = 0, val learning: Int = 0, val review: Int = 0) {
    val total: Int get() = new + learning + review
}

@Serializable
data class QueueEntry(
    @SerialName("card_id") val cardId: String,
    @SerialName("deck_id") val deckId: String = "",
    val kind: String = "new",
)

@Serializable
data class StudyQueue(
    val learning: List<QueueEntry> = emptyList(),
    val main: List<QueueEntry> = emptyList(),
    val counts: DueCounts = DueCounts(),
)

@Serializable
data class MediaInfo(val sha256: String, val available: Boolean)

/** `ShownCard` without the tree, which [decodeShown] decodes strictly. */
@Serializable
private data class ShownMeta(
    @SerialName("card_id") val cardId: String,
    @SerialName("note_key") val noteKey: String,
    @SerialName("deck_id") val deckId: String,
    @SerialName("deck_title") val deckTitle: String,
    val media: Map<String, MediaInfo> = emptyMap(),
    val autoplay: Boolean = true,
)

data class ShownCard(
    val cardId: String,
    val noteKey: String,
    val deckId: String,
    val deckTitle: String,
    val card: Card,
    val media: Map<String, MediaInfo>,
    val autoplay: Boolean,
)

fun decodeShown(json: String): ShownCard {
    val root = AppJson.parseToJsonElement(json).jsonObject
    val meta = AppJson.decodeFromJsonElement(ShownMeta.serializer(), root)
    val card = CardJson.decodeFromJsonElement(Card.serializer(), root.getValue("card"))
    return ShownCard(meta.cardId, meta.noteKey, meta.deckId, meta.deckTitle, card, meta.media, meta.autoplay)
}

@Serializable
data class Schedule(
    val phase: String,
    val due: JsonObject,
    @SerialName("interval_days") val intervalDays: Int = 0,
    @SerialName("step_secs") val stepSecs: Int = 0,
)

@Serializable
data class AnswerOutcome(val schedule: Schedule)

@Serializable
data class AllAnswers(val again: AnswerOutcome, val hard: AnswerOutcome, val good: AnswerOutcome, val easy: AnswerOutcome) {
    fun byGrade(grade: Int): AnswerOutcome = when (grade) {
        1 -> again
        2 -> hard
        3 -> good
        else -> easy
    }
}

@Serializable
data class AnswerResult(
    @SerialName("card_id") val cardId: String,
    val next: QueueEntry? = null,
    val counts: DueCounts = DueCounts(),
    val leeched: Boolean = false,
    val suspended: Boolean = false,
)

/** The interval a grade gives, as on the grade buttons: `10m`, `5d`, `3.2mo`, `1.4y`. */
fun intervalLabel(schedule: Schedule, nowMs: Long = System.currentTimeMillis()): String {
    val kind = schedule.due["kind"]?.jsonPrimitive?.contentOrNull
    if (kind == "at") {
        val ms = schedule.due["ms"]?.jsonPrimitive?.long ?: nowMs
        return durationLabel(((ms - nowMs) / 1000).coerceAtLeast(0))
    }
    if (schedule.phase == "learning" || schedule.phase == "relearning") {
        if (schedule.intervalDays == 0 || schedule.stepSecs > 0) return durationLabel(schedule.stepSecs.toLong())
    }
    return daysLabel(schedule.intervalDays)
}

fun durationLabel(secs: Long): String = when {
    secs < 60 -> "<1m"
    secs < 3600 -> "${(secs / 60.0).roundToInt()}m"
    secs < 86_400 -> "${(secs / 3600.0).roundToInt()}h"
    else -> daysLabel((secs / 86_400.0).roundToInt())
}

fun daysLabel(days: Int): String = when {
    days < 30 -> "${days.coerceAtLeast(1)}d"
    days < 365 -> "%.1fmo".format(days / 30.4)
    else -> "%.1fy".format(days / 365.0)
}

// ── Import (crates/core/src/import.rs) ──────────────────────────────────

@Serializable
data class TargetPreview(
    @SerialName("deck_id") val deckId: String,
    val mode: String,
    @SerialName("default_mode") val defaultMode: String,
    val candidates: List<DeckView> = emptyList(),
    @SerialName("title_differs") val titleDiffers: Boolean = false,
)

@Serializable
data class FieldConflict(val field: String, val learner: JsonElement = JsonNull, val `package`: JsonElement = JsonNull, val chosen: String = "learner")

@Serializable
data class NoteUpdate(
    @SerialName("note_id") val noteId: String,
    @SerialName("package_fields") val packageFields: List<String> = emptyList(),
    @SerialName("tags_added") val tagsAdded: List<String> = emptyList(),
    @SerialName("tags_removed") val tagsRemoved: List<String> = emptyList(),
    val conflicts: List<FieldConflict> = emptyList(),
    val restored: Boolean = false,
)

@Serializable
data class MissingNote(@SerialName("note_id") val noteId: String, val remembered: Boolean = false, val choice: String = "keep")

@Serializable
data class Rename(@SerialName("old_note") val oldNote: String, @SerialName("new_note") val newNote: String, val accepted: Boolean = true)

@Serializable
data class CardChanges(
    val new: List<String> = emptyList(),
    val kept: List<String> = emptyList(),
    val restored: List<String> = emptyList(),
    val archived: List<String> = emptyList(),
    val deleted: List<String> = emptyList(),
)

@Serializable
data class AssetChange(val path: String, val size: Long)

@Serializable
data class AssetChanges(
    val added: List<AssetChange> = emptyList(),
    val replaced: List<AssetChange> = emptyList(),
    val removed: List<AssetChange> = emptyList(),
)

@Serializable
data class ImportPreview(
    @SerialName("package_id") val packageId: String,
    val title: String,
    val target: TargetPreview,
    val added: List<String> = emptyList(),
    val updated: List<NoteUpdate> = emptyList(),
    val unchanged: List<String> = emptyList(),
    @SerialName("learner_created") val learnerCreated: List<NoteUpdate> = emptyList(),
    val missing: List<MissingNote> = emptyList(),
    val deleted: List<String> = emptyList(),
    val renames: List<Rename> = emptyList(),
    val cards: CardChanges = CardChanges(),
    val assets: AssetChanges = AssetChanges(),
)

@Serializable
data class ImportReport(@SerialName("deck_id") val deckId: String)

/** The learner's import choices, as `ImportChoices` JSON. Defaults are the core's. */
data class ImportChoicesState(
    /** `auto`, `update`, `separate`. */
    val target: String = "auto",
    val targetDeck: String? = null,
    /** note → field → `learner` | `package`. */
    val conflicts: Map<String, Map<String, String>> = emptyMap(),
    /** note → `keep` | `remove`. */
    val missing: Map<String, String> = emptyMap(),
    val restoreDeleted: Set<String> = emptySet(),
    val rejectedRenames: Set<String> = emptySet(),
) {
    fun toJson(): String {
        val target: JsonElement = when (target) {
            "update" -> JsonObject(mapOf("mode" to JsonPrimitive("update"), "deck_id" to JsonPrimitive(targetDeck)))
            "separate" -> JsonObject(mapOf("mode" to JsonPrimitive("separate")))
            else -> JsonObject(mapOf("mode" to JsonPrimitive("auto")))
        }
        return JsonObject(
            mapOf(
                "target" to target,
                "conflicts" to JsonObject(conflicts.mapValues { (_, f) -> JsonObject(f.mapValues { JsonPrimitive(it.value) }) }),
                "missing" to JsonObject(missing.mapValues { JsonPrimitive(it.value) }),
                "restore_deleted" to kotlinx.serialization.json.JsonArray(restoreDeleted.map(::JsonPrimitive)),
                "rejected_renames" to kotlinx.serialization.json.JsonArray(rejectedRenames.map(::JsonPrimitive)),
            ),
        ).toString()
    }
}

// ── Browse and conflicts (crates/core/src/browse.rs) ─────────────────────

@Serializable
data class CardRow(
    @SerialName("card_id") val cardId: String,
    @SerialName("deck_id") val deckId: String,
    @SerialName("note_key") val noteKey: String,
    val variant: String = "",
    @SerialName("note_type") val noteType: String = "",
    @SerialName("sort_field") val sortField: String = "",
    val tags: List<String> = emptyList(),
    val phase: String = "new",
    val due: JsonObject = JsonObject(emptyMap()),
    @SerialName("interval_days") val intervalDays: Int = 0,
    val reps: Int = 0,
    val lapses: Int = 0,
    val suspended: Boolean = false,
    val buried: Boolean = false,
    val status: String = "live",
)

@Serializable
data class ConflictFieldEntry(
    @SerialName("field_id") val fieldId: Int,
    val name: String,
    val current: JsonElement = JsonNull,
    val proposed: JsonElement = JsonNull,
)

@Serializable
data class ConflictEntry(
    val id: String,
    @SerialName("record_type") val recordType: String,
    @SerialName("record_id") val recordId: String,
    val kind: String,
    val fields: List<ConflictFieldEntry> = emptyList(),
    val open: Boolean = true,
)

/** `MediaSyncReport` (crates/core/src/media.rs). */
@Serializable
data class MediaSyncReport(
    val uploaded: Int = 0,
    @SerialName("already_on_server") val alreadyOnServer: Int = 0,
    @SerialName("too_large") val tooLarge: List<String> = emptyList(),
    @SerialName("upload_failed") val uploadFailed: List<String> = emptyList(),
    val downloaded: Int = 0,
    val unavailable: List<String> = emptyList(),
    @SerialName("download_failed") val downloadFailed: List<String> = emptyList(),
)

/** `MediaStatus`: local media counts. */
@Serializable
data class MediaStatus(
    val local: Int = 0,
    @SerialName("pending_upload") val pendingUpload: Int = 0,
    val missing: Int = 0,
    @SerialName("missing_due_soon") val missingDueSoon: Int = 0,
)

@Serializable
data class SyncResult(val rounds: Int, val done: Boolean, val backoff: Boolean, val blocked: Boolean, val unacked: Int)

/** A conflict or import value as short plain text for side-by-side display. */
fun valueText(value: JsonElement): String = when (value) {
    JsonNull -> "(empty)"
    is JsonPrimitive -> value.contentOrNull ?: "(empty)"
    else -> AppJson.encodeToString(JsonElement.serializer(), value)
}.replace(Regex("<[^>]+>"), "").take(400)
