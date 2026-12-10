package dev.inza.app.core

import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

// The parts of the core's serde JSON (crates/core, crates/sched) that the app
// reads. Lenient: unknown keys are ignored, so the app only names what it
// shows. The card tree itself goes through the painter's strict decoder.

val AppJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
}

// ── Decks and counts ────────────────────────────────────────────────────

@Serializable
enum class RecordStatus {
    @SerialName("live") Live,
    @SerialName("archived") Archived,
    @SerialName("deleted") Deleted,
}

@Serializable
data class DeckView(
    val id: String,
    val title: String,
    val description: String? = null,
    val language: String? = null,
    val license: String? = null,
    @SerialName("package_id") val packageId: String? = null,
    val preset: String = "default",
    val status: RecordStatus = RecordStatus.Live,
)

@Serializable
data class DueCounts(val new: Int = 0, val learning: Int = 0, val review: Int = 0) {
    val total: Int get() = new + learning + review
}

/** A deck with today's counts. */
data class DeckSummary(val deck: DeckView, val counts: DueCounts)

/** One deck's counts, from the core's `deck_counts`. */
@Serializable
data class DeckCounts(@SerialName("deck_id") val deckId: String, val counts: DueCounts)

@Serializable
enum class QueueKind {
    @SerialName("new") New,
    @SerialName("learning") Learning,
    @SerialName("interday_learning") InterdayLearning,
    @SerialName("review") Review,
}

@Serializable
data class QueueEntry(
    @SerialName("card_id") val cardId: String,
    @SerialName("deck_id") val deckId: String = "",
    val kind: QueueKind = QueueKind.New,
    /** For intraday learning: when it is due, in Unix milliseconds. */
    @SerialName("due_ms") val dueMs: Long? = null,
)

@Serializable
data class StudyQueue(
    /** Intraday learning cards due today, earliest first. */
    val learning: List<QueueEntry> = emptyList(),
    val main: List<QueueEntry> = emptyList(),
    val counts: DueCounts = DueCounts(),
    @SerialName("learn_ahead_secs") val learnAheadSecs: Int = 0,
)

/** `inza_core::StudyNext`: a queue and the card to show now from it. */
@Serializable
data class StudyNext(val queue: StudyQueue = StudyQueue(), val next: QueueEntry? = null)

// ── Showing and answering ──────────────────────────────────────────────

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

/** One rendered side of a card, with the blobs its asset paths name. */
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
enum class Phase {
    @SerialName("new") New,
    @SerialName("learning") Learning,
    @SerialName("review") Review,
    @SerialName("relearning") Relearning,
}

/** `Due`: a new-card position, a time (intraday learning), or a day number. */
@Serializable
data class Due(val kind: String, val ms: Long? = null, val day: Int? = null, val position: Int? = null)

@Serializable
data class Schedule(
    val phase: Phase,
    val due: Due,
    @SerialName("interval_days") val intervalDays: Int = 0,
    @SerialName("step_secs") val stepSecs: Int = 0,
)

@Serializable
data class AnswerOutcome(val schedule: Schedule)

@Serializable
data class AllAnswers(val again: AnswerOutcome, val hard: AnswerOutcome, val good: AnswerOutcome, val easy: AnswerOutcome) {
    fun byGrade(grade: Grade): AnswerOutcome = when (grade) {
        Grade.Again -> again
        Grade.Hard -> hard
        Grade.Good -> good
        Grade.Easy -> easy
    }
}

enum class Grade(val number: Int, val label: String) {
    Again(1, "Again"),
    Hard(2, "Hard"),
    Good(3, "Good"),
    Easy(4, "Easy"),
}

@Serializable
data class AnswerResult(
    @SerialName("card_id") val cardId: String,
    val next: QueueEntry? = null,
    val counts: DueCounts = DueCounts(),
    val leeched: Boolean = false,
    val suspended: Boolean = false,
)

// ── Notes ───────────────────────────────────────────────────────────────

/**
 * A stored note (`NoteView`). [note] stays JSON in the deck format, so an
 * edit changes only the fields the editor knows and keeps the rest (media,
 * masks) exactly as they were.
 */
@Serializable
data class NoteView(
    val key: String,
    @SerialName("deck_id") val deckId: String,
    @SerialName("note_id") val noteId: String,
    val note: JsonObject,
    val status: RecordStatus = RecordStatus.Live,
    val imported: Boolean = false,
)

// ── Import (crates/core/src/import.rs) ──────────────────────────────────

/** Where a previewed import goes: a new deck, an update of a stored one, or a separate copy. */
@Serializable
enum class TargetMode {
    @SerialName("new") New,
    @SerialName("update") Update,
    @SerialName("separate") Separate,
}

/** The learner's choice of target (`DeckTarget`); [Auto] takes the preview's default. */
@Serializable
enum class TargetChoice {
    @SerialName("auto") Auto,
    @SerialName("update") Update,
    @SerialName("separate") Separate,
}

@Serializable
data class TargetPreview(
    @SerialName("deck_id") val deckId: String,
    val mode: TargetMode,
    @SerialName("default_mode") val defaultMode: TargetMode,
    val candidates: List<DeckView> = emptyList(),
    @SerialName("title_differs") val titleDiffers: Boolean = false,
)

@Serializable
enum class Pick {
    @SerialName("learner") Learner,
    @SerialName("package") Package,
}

@Serializable
data class FieldConflict(
    /** `prompt`, `masks/acl`, … or `*` for the whole note. */
    val field: String,
    /** The version of the last import (null: unknown or absent). */
    val base: JsonElement = JsonNull,
    val learner: JsonElement = JsonNull,
    val `package`: JsonElement = JsonNull,
    val chosen: Pick = Pick.Learner,
)

@Serializable
data class TypeChange(
    val from: String,
    val to: String,
    @SerialName("old_cards") val oldCards: List<String> = emptyList(),
    @SerialName("new_cards") val newCards: List<String> = emptyList(),
    /** Old variant → new variant. */
    val mapping: Map<String, String> = emptyMap(),
)

@Serializable
data class NoteUpdate(
    @SerialName("note_id") val noteId: String,
    @SerialName("package_fields") val packageFields: List<String> = emptyList(),
    @SerialName("tags_added") val tagsAdded: List<String> = emptyList(),
    @SerialName("tags_removed") val tagsRemoved: List<String> = emptyList(),
    val conflicts: List<FieldConflict> = emptyList(),
    @SerialName("type_change") val typeChange: TypeChange? = null,
    val restored: Boolean = false,
    @SerialName("personal_filled") val personalFilled: Boolean = false,
    @SerialName("merge_invalid") val mergeInvalid: Boolean = false,
)

@Serializable
enum class MissingChoice {
    @SerialName("keep") Keep,
    @SerialName("remove") Remove,
}

@Serializable
data class MissingNote(
    @SerialName("note_id") val noteId: String,
    val remembered: Boolean = false,
    val choice: MissingChoice = MissingChoice.Keep,
)

@Serializable
data class Rename(
    @SerialName("old_note") val oldNote: String,
    @SerialName("new_note") val newNote: String,
    val accepted: Boolean = true,
)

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
    @SerialName("deck_fields") val deckFields: List<String> = emptyList(),
    /** Deck details (`title`, `description`, …) that the learner and the package both changed. */
    @SerialName("deck_conflicts") val deckConflicts: List<FieldConflict> = emptyList(),
) {
    /** Notes whose import asks the learner to pick a version. */
    val conflicted: List<NoteUpdate> get() = (updated + learnerCreated).filter { it.conflicts.isNotEmpty() }

    /** Updated notes that change: fields from the package, tags, or a type. */
    val changed: List<NoteUpdate>
        get() = updated.filter {
            it.packageFields.isNotEmpty() || it.tagsAdded.isNotEmpty() || it.tagsRemoved.isNotEmpty() ||
                it.typeChange != null || it.restored || it.personalFilled
        }
}

@Serializable
data class ImportReport(@SerialName("deck_id") val deckId: String)

/**
 * The learner's import choices (`ImportChoices`). Unset choices take the
 * defaults of DECK_DESIGN §11, which the core applies.
 */
@Serializable
data class ImportChoices(
    val target: Target = Target(TargetChoice.Auto),
    /** Note → field → pick. */
    val conflicts: Map<String, Map<String, Pick>> = emptyMap(),
    /** Note → a pick for every conflict of the note. */
    @SerialName("note_conflicts") val noteConflicts: Map<String, Pick> = emptyMap(),
    /** A pick for every conflict at once. */
    @SerialName("all_conflicts") val allConflicts: Pick? = null,
    /** Deck detail → pick. */
    @SerialName("deck_conflicts") val deckConflicts: Map<String, Pick> = emptyMap(),
    val missing: Map<String, MissingChoice> = emptyMap(),
    @SerialName("all_missing") val allMissing: MissingChoice? = null,
    /** Added note IDs whose possible rename the learner rejects. */
    @SerialName("rejected_renames") val rejectedRenames: Set<String> = emptySet(),
    /** Note → old variant → new variant. */
    @SerialName("type_maps") val typeMaps: Map<String, Map<String, String>> = emptyMap(),
    @SerialName("restore_deleted") val restoreDeleted: Set<String> = emptySet(),
) {
    @Serializable
    data class Target(val mode: TargetChoice, @SerialName("deck_id") val deckId: String? = null)

    fun pick(note: String, field: String, pick: Pick) =
        copy(conflicts = conflicts + (note to (conflicts[note].orEmpty() + (field to pick))))

    /** One pick for every conflict of [note]; it replaces the note's picks per field. */
    fun pickNote(note: String, pick: Pick) = copy(conflicts = conflicts - note, noteConflicts = noteConflicts + (note to pick))

    /** One pick for every conflict, the deck's too; it replaces every other pick. */
    fun pickAll(pick: Pick) = copy(conflicts = emptyMap(), noteConflicts = emptyMap(), deckConflicts = emptyMap(), allConflicts = pick)

    fun missingAll(choice: MissingChoice) = copy(missing = emptyMap(), allMissing = choice)

    fun toJson(): String = AppJson.encodeToString(serializer(), this)
}

// ── Browse, stats, conflicts (crates/core/src/browse.rs) ────────────────

@Serializable
enum class StateFilter {
    @SerialName("new") New,
    @SerialName("learning") Learning,
    @SerialName("review") Review,
    @SerialName("due") Due,
    @SerialName("suspended") Suspended,
    @SerialName("buried") Buried,
    @SerialName("archived") Archived,
}

/** A browser search (`SearchQuery`): the rows after [offset], at most [limit] (0: all). */
@Serializable
data class SearchQuery(
    val deck: String? = null,
    val text: String? = null,
    val state: StateFilter? = null,
    val offset: Int = 0,
    val limit: Int = 0,
)

@Serializable
data class CardRow(
    @SerialName("card_id") val cardId: String,
    @SerialName("deck_id") val deckId: String,
    @SerialName("note_key") val noteKey: String,
    val variant: String = "",
    @SerialName("note_type") val noteType: String = "",
    @SerialName("sort_field") val sortField: String = "",
    val tags: List<String> = emptyList(),
    val phase: Phase = Phase.New,
    @SerialName("interval_days") val intervalDays: Int = 0,
    val reps: Int = 0,
    val lapses: Int = 0,
    val suspended: Boolean = false,
    val buried: Boolean = false,
    val status: RecordStatus = RecordStatus.Live,
    val position: Int = 0,
)

/** A card of a note (`CardRecordView`). */
@Serializable
data class NoteCard(val id: String, val variant: String = "", val suspended: Boolean = false, val status: RecordStatus = RecordStatus.Live)

/** Matches of a search per state filter ([all]: no filter). */
@Serializable
data class SearchCounts(
    val all: Int = 0,
    val new: Int = 0,
    val learning: Int = 0,
    val review: Int = 0,
    val due: Int = 0,
    val suspended: Int = 0,
    val buried: Int = 0,
    val archived: Int = 0,
)

/** One page of a search, the number of matches, and the matches per state. */
@Serializable
data class SearchPage(
    val total: Int = 0,
    val counts: SearchCounts = SearchCounts(),
    val rows: List<CardRow> = emptyList(),
)

@Serializable
data class ForecastDay(val day: Int, val learning: Int = 0, val review: Int = 0)

@Serializable
data class TrueRetention(
    @SerialName("young_passed") val youngPassed: Int = 0,
    @SerialName("young_failed") val youngFailed: Int = 0,
    @SerialName("mature_passed") val maturePassed: Int = 0,
    @SerialName("mature_failed") val matureFailed: Int = 0,
    val retention: Float? = null,
    @SerialName("young_retention") val youngRetention: Float? = null,
    @SerialName("mature_retention") val matureRetention: Float? = null,
)

@Serializable
data class Stats(
    val due: DueCounts = DueCounts(),
    @SerialName("total_cards") val totalCards: Int = 0,
    @SerialName("new_cards") val newCards: Int = 0,
    @SerialName("learning_cards") val learningCards: Int = 0,
    @SerialName("review_cards") val reviewCards: Int = 0,
    @SerialName("suspended_cards") val suspendedCards: Int = 0,
    @SerialName("archived_cards") val archivedCards: Int = 0,
    @SerialName("reviews_today") val reviewsToday: Int = 0,
    @SerialName("time_today_ms") val timeTodayMs: Long = 0,
    val forecast: List<ForecastDay> = emptyList(),
    val retention: TrueRetention = TrueRetention(),
    /** One year of days, oldest first, the last one today (the ReviewHeatmap); empty when no card matches. */
    @SerialName("reviews_per_day") val reviewsPerDay: List<DayReviews> = emptyList(),
    /** Days in a row with reviews, up to today (or yesterday, before today's first review). */
    @SerialName("streak_days") val streakDays: Int = 0,
    @SerialName("total_reviews") val totalReviews: Int = 0,
)

/** `DayReviews`: [day] counts days since 1970-01-01 at the user's day boundary. */
@Serializable
data class DayReviews(val day: Int, val reviews: Int)

@Serializable
data class ConflictField(
    @SerialName("field_id") val fieldId: Int,
    val name: String,
    val current: JsonElement = JsonNull,
    val proposed: JsonElement = JsonNull,
)

@Serializable
enum class ConflictKind {
    @SerialName("field") Field,
    @SerialName("whole_record") WholeRecord,
    @SerialName("edit_on_deleted") EditOnDeleted,
    @SerialName("stale_delete") StaleDelete,
}

@Serializable
data class Conflict(
    val id: String,
    @SerialName("record_type") val recordType: String,
    @SerialName("record_id") val recordId: String,
    val kind: ConflictKind = ConflictKind.Field,
    val fields: List<ConflictField> = emptyList(),
    val open: Boolean = true,
)

/** The learner's choice for one conflict field (`FieldChoice`): the server's value, the other device's, or a new one. */
sealed interface FieldChoice {
    data object Current : FieldChoice

    data object Proposed : FieldChoice

    /** A value in the field's shape; null removes it. */
    data class Value(val value: JsonElement) : FieldChoice
}

/** An event the server refused (SYNC_DESIGN §9.5): its server `seq`, the reason, and what this device's change held. */
@Serializable
data class Rejection(val seq: Long = 0, val reason: String = "", val lost: LostChange? = null)

/** `LostChange`: the record a rejected change of this device was for, and the values it held. */
@Serializable
data class LostChange(
    @SerialName("record_type") val recordType: String,
    @SerialName("record_id") val recordId: String,
    val fields: List<LostField> = emptyList(),
)

@Serializable
data class LostField(@SerialName("field_id") val fieldId: Int, val name: String, val value: JsonElement = JsonNull)

@Serializable
data class SyncIssues(val rejected: List<Rejection> = emptyList(), val conflicts: List<Conflict> = emptyList())

// ── Presets and user settings (crates/core/src/model.rs) ────────────────

@Serializable
enum class LeechAction {
    @SerialName("tag") Tag,
    @SerialName("suspend") Suspend,
}

@Serializable
data class DeckPreset(
    @SerialName("new_per_day") val newPerDay: Int = 20,
    @SerialName("reviews_per_day") val reviewsPerDay: Int = 200,
    @SerialName("learning_steps_mins") val learningStepsMins: List<Float> = listOf(1f, 10f),
    @SerialName("relearning_steps_mins") val relearningStepsMins: List<Float> = listOf(10f),
    @SerialName("maximum_interval_days") val maximumIntervalDays: Int = 36_500,
    @SerialName("desired_retention") val desiredRetention: Float = 0.9f,
    @SerialName("fsrs_parameters") val fsrsParameters: List<Float> = emptyList(),
    @SerialName("leech_threshold") val leechThreshold: Int = 8,
    @SerialName("leech_action") val leechAction: LeechAction = LeechAction.Tag,
    @SerialName("bury_new") val buryNew: Boolean = false,
    @SerialName("bury_reviews") val buryReviews: Boolean = false,
    @SerialName("bury_interday_learning") val buryInterdayLearning: Boolean = false,
    val order: QueueOrder = QueueOrder(),
)

/** `QueueOrder`. The values are the core's snake_case names, listed in [QueueOrder.Companion]. */
@Serializable
data class QueueOrder(
    @SerialName("new_gather") val newGather: String = "deck",
    @SerialName("review_order") val reviewOrder: String = "due_then_random",
    @SerialName("new_review_mix") val newReviewMix: String = "mix_with_reviews",
    @SerialName("interday_learning_mix") val interdayLearningMix: String = "mix_with_reviews",
) {
    companion object {
        val newGatherOptions = listOf(
            "deck" to "Deck, then position",
            "position_ascending" to "Position",
            "position_descending" to "Position, latest first",
            "random_notes" to "Random notes",
            "random_cards" to "Random cards",
        )
        val reviewOrderOptions = listOf(
            "due_then_random" to "Due date, then random",
            "intervals_ascending" to "Shortest interval first",
            "intervals_descending" to "Longest interval first",
            "retrievability_ascending" to "Lowest retrievability first",
            "random" to "Random",
        )
        val mixOptions = listOf(
            "mix_with_reviews" to "Mix with reviews",
            "after_reviews" to "After reviews",
            "before_reviews" to "Before reviews",
        )
    }
}

@Serializable
data class PresetView(
    val id: String,
    val name: String,
    val preset: DeckPreset,
    val autoplay: Boolean = true,
)

@Serializable
data class OptimizeResult(
    val improved: Boolean = false,
    @SerialName("review_count") val reviewCount: Int = 0,
    @SerialName("log_loss_before") val logLossBefore: Float = 0f,
    @SerialName("log_loss_after") val logLossAfter: Float = 0f,
)

@Serializable
data class UserSettings(
    val timezone: String = "UTC",
    @SerialName("day_start_hour") val dayStartHour: Int = 4,
    @SerialName("learn_ahead_mins") val learnAheadMins: Int = 20,
    @SerialName("new_per_day") val newPerDay: Int? = null,
    @SerialName("reviews_per_day") val reviewsPerDay: Int? = null,
    @SerialName("new_cards_ignore_review_limit") val newCardsIgnoreReviewLimit: Boolean = false,
    @SerialName("load_balancing") val loadBalancing: Boolean = true,
)

@Serializable
data class UserSettingsView(
    val settings: UserSettings = UserSettings(),
    @SerialName("typed_answers") val typedAnswers: Boolean = true,
)

// ── Media (crates/core/src/media.rs) ────────────────────────────────────

@Serializable
data class MediaSyncReport(
    val uploaded: Int = 0,
    @SerialName("upload_failed") val uploadFailed: List<String> = emptyList(),
    val downloaded: Int = 0,
    @SerialName("download_failed") val downloadFailed: List<String> = emptyList(),
)

@Serializable
data class MediaStatus(
    val local: Int = 0,
    @SerialName("pending_upload") val pendingUpload: Int = 0,
    val missing: Int = 0,
    @SerialName("missing_due_soon") val missingDueSoon: Int = 0,
)
