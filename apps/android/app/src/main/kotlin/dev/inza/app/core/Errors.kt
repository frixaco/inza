package dev.inza.app.core

import dev.inza.app.account.SignInException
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

/** The core's own message (not the binding's debug text), or the platform's. */
fun Throwable.toUserError(): UserError = when (this) {
    is InzaException.Failed -> {
        val parsed = runCatching { AppJson.decodeFromString(ErrorJson.serializer(), json) }.getOrNull()
        UserError(kind, parsed?.message?.ifBlank { null } ?: detail, parsed?.problems.orEmpty())
    }
    // The platform's messages ("Failed to connect to /10.0.2.2:8080") are for developers.
    is java.net.ConnectException, is java.net.UnknownHostException, is java.net.SocketTimeoutException, is java.net.NoRouteToHostException ->
        UserError("network", "The server cannot be reached. Check its address and the network.")
    is SignInException -> UserError("sign_in", message.orEmpty())
    is IOException -> UserError("network", "The connection to the server failed. Try again.")
    else -> UserError("internal", message ?: javaClass.simpleName)
}

fun Throwable.userMessage(): String = toUserError().message
