package dev.inza.app.core

import dev.inza.app.account.SignInException
import dev.inza.app.sync.AnswerTooLarge
import dev.inza.ffi.InzaException
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.io.IOException

/** One deck format problem, with where it is and how to fix it (crates/deck `Problem`). */
@Serializable
data class Problem(
    val message: String,
    val file: String? = null,
    @SerialName("note_id") val noteId: String? = null,
    val field: String? = null,
    val line: Int? = null,
    val fix: String? = null,
) {
    /** `notes/basics.yaml:12 · oxygen · answer[0]`. */
    val place: String
        get() = listOfNotNull(
            file?.let { f -> line?.let { "$f:$it" } ?: f },
            noteId,
            this.field,
        ).joinToString(" · ")
}

@Serializable
private data class ErrorJson(val kind: String = "error", val message: String = "", val problems: List<Problem> = emptyList())

/** An error for the learner: what went wrong and, for a deck, each problem. */
data class UserError(val kind: String, val message: String, val problems: List<Problem> = emptyList())

/** [UserError.kind] of a write that found no space on this device: SQLite's or the platform's message. */
const val STORAGE_FULL = "storage_full"

/** [UserError.kind] of an account database that is not a database or has malformed pages. */
const val DAMAGED = "damaged"

/** [UserError.kind] of an undo that the core refused: another connection or a sync changed the account after this one's last change. */
const val UNDO_BLOCKED = "undo_blocked"

/** [UserError.kind] of an undo with nothing of this app's to take back. */
const val NOTHING_TO_UNDO = "nothing_to_undo"

private fun String.saysDiskFull() = lowercase().let { "disk is full" in it || "no space left" in it || "enospc" in it }

/** The core's message as a sentence, without its kind: `invalid: not undone: …` → `Not undone: ….` */
private fun sentence(message: String): String {
    val text = message.removePrefix("invalid: ")
    if (text.isEmpty()) return text
    val s = text.replaceFirstChar { it.uppercaseChar() }
    return if (s.last() in ".?!") s else "$s."
}

/** The core's own message (not the binding's debug text), or the platform's. */
fun Throwable.toUserError(): UserError = when (this) {
    is InzaException.Failed -> {
        val parsed = runCatching { AppJson.decodeFromString(ErrorJson.serializer(), json) }.getOrNull()
        val message = parsed?.message?.ifBlank { null } ?: detail
        val problems = parsed?.problems.orEmpty()
        // SQLite's text ("sqlite: database or disk is full") says nothing to the learner. It comes as
        // kind storage from the core and as kind sync from the event log under it (an import's commit).
        val sqlite = kind == "storage" || (kind == "sync" && "sqlite:" in message)
        when {
            sqlite && message.saysDiskFull() -> UserError(STORAGE_FULL, DISK_FULL)
            sqlite && ("not a database" in message || "malformed" in message) ->
                UserError(DAMAGED, "The account's database on this device is damaged.")
            kind == UNDO_BLOCKED -> UserError(UNDO_BLOCKED, sentence(message) + " Undo takes back only your own last change.")
            // The message of a deck error is its problems again, one per line; they show as rows.
            problems.isNotEmpty() -> UserError(kind, "${problems.size} ${if (problems.size == 1) "problem" else "problems"} with the deck format.", problems)
            else -> UserError(kind, sentence(message))
        }
    }
    // A full disk while copying a package or media: not the network's fault.
    is IOException if message.orEmpty().saysDiskFull() -> UserError(STORAGE_FULL, DISK_FULL)
    // The platform's messages ("Failed to connect to /10.0.2.2:8080") are for developers.
    is java.net.ConnectException, is java.net.UnknownHostException, is java.net.SocketTimeoutException, is java.net.NoRouteToHostException ->
        UserError("network", "The server cannot be reached. Check its address and the network.")
    is SignInException -> UserError("sign_in", message.orEmpty())
    // The server was reached; its answer was over the limit (the sentence).
    is AnswerTooLarge -> UserError("network", message.orEmpty())
    is IOException -> UserError("network", "The connection to the server failed. Try again.")
    else -> UserError("internal", message ?: javaClass.simpleName)
}

fun Throwable.userMessage(): String = toUserError().message

private const val DISK_FULL = "This device is out of storage space. Free some space and try again."
