package dev.inza.app.ui

import dev.inza.app.core.Phase
import dev.inza.app.core.Schedule
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.text.DateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.roundToInt
import kotlin.math.roundToLong

// Short labels for numbers and times, in the forms the design system shows
// (`10m`, `5d`, `3.2mo`, `1.4y`; tabular counts with grouping).

/** The wait a grade gives, as on the grade buttons. */
fun intervalLabel(schedule: Schedule, nowMs: Long): String {
    val at = schedule.due.ms
    // Rounded, not truncated: the core set `at` a moment before [nowMs], so a 1-minute step is 59.99 s away.
    if (schedule.due.kind == "at" && at != null) return durationLabel(((at - nowMs) / 1000.0).roundToLong().coerceAtLeast(0))
    val learning = schedule.phase == Phase.Learning || schedule.phase == Phase.Relearning
    if (learning && schedule.stepSecs > 0) return durationLabel(schedule.stepSecs.toLong())
    return daysLabel(schedule.intervalDays)
}

/** Rounded to the unit it is shown in, so 59 min 40 s is `1h`, not `60m`. */
fun durationLabel(secs: Long): String {
    val mins = (secs / 60.0).roundToInt()
    val hours = (secs / 3_600.0).roundToInt()
    return when {
        secs < 60 -> "<1m"
        mins < 60 -> "${mins}m"
        hours < 24 -> "${hours}h"
        else -> daysLabel((secs / 86_400.0).roundToInt())
    }
}

fun daysLabel(days: Int): String = when {
    days < 30 -> "${days.coerceAtLeast(1)}d"
    days < 365 -> decimal(days / 30.4) + "mo"
    else -> decimal(days / 365.0) + "y"
}

/** One decimal, without a trailing `.0`. */
private fun decimal(x: Double): String {
    val tenths = (x * 10).roundToLong()
    return if (tenths % 10 == 0L) (tenths / 10).toString() else String.format(Locale.getDefault(), "%.1f", tenths / 10.0)
}

/** `1 card`, `1,204 cards`. */
fun count(n: Int, noun: String, plural: String = noun + "s"): String =
    String.format(Locale.getDefault(), "%,d %s", n, if (n == 1) noun else plural)

fun number(n: Int): String = String.format(Locale.getDefault(), "%,d", n)

fun sizeLabel(bytes: Long): String = when {
    bytes < 1_024 -> "$bytes B"
    // Below what rounds to 1024.0 KB.
    bytes < 1_024 * 1_024 - 51 -> String.format(Locale.getDefault(), "%.1f KB", bytes / 1_024.0)
    else -> String.format(Locale.getDefault(), "%.1f MB", bytes / (1_024.0 * 1_024))
}

/** Time spent: `45 s`, `12 min`, `1 h 5 min`. */
fun spentLabel(ms: Long): String {
    val secs = ms / 1000
    return when {
        secs < 60 -> "$secs s"
        secs < 3_600 -> "${secs / 60} min"
        else -> "${secs / 3_600} h ${secs % 3_600 / 60} min"
    }
}

/** When something happened: `just now`, `4 min ago`, `3 h ago`, or the date. */
fun agoLabel(atMs: Long, nowMs: Long): String {
    val secs = (nowMs - atMs) / 1000
    return when {
        secs < 60 -> "just now"
        secs < 3_600 -> "${secs / 60} min ago"
        secs < 86_400 -> "${secs / 3_600} h ago"
        else -> DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(atMs))
    }
}

/**
 * A stored field value for reading side by side, as text: the text of its
 * HTML, a content part as `label: text`, a mask as its answer, one list
 * item per line; anything else as compact JSON, and no value as `—`.
 */
fun contentText(value: JsonElement): String = valueText(value).ifEmpty { "—" }

private fun valueText(value: JsonElement): String = when (value) {
    JsonNull -> ""
    is JsonPrimitive -> if (value.isString) htmlText(value.content) else value.content
    is JsonArray -> value.map(::valueText).filter { it.isNotEmpty() }.joinToString("\n")
    is JsonObject -> when {
        "html" in value || "label" in value -> {
            val text = value["html"]?.let(::valueText).orEmpty()
            (value["label"] as? JsonPrimitive)?.content?.let { "$it: $text" } ?: text
        }
        "answer" in value -> valueText(value.getValue("answer"))
        else -> value.toString()
    }
}

private val tag = Regex("<[^>]*>")
private val entities = mapOf("&lt;" to "<", "&gt;" to ">", "&quot;" to "\"", "&#39;" to "'", "&nbsp;" to " ", "&amp;" to "&")

/** The text of safe HTML (DECK_DESIGN §6): no tags, the entities the format uses decoded. */
private fun htmlText(html: String): String =
    entities.entries.fold(html.replace(tag, "")) { text, (entity, char) -> text.replace(entity, char) }

/** A card by its note type and variant ID (DECK_DESIGN §9): `Forward card`, `Cloze c2`, `Mask acl`. */
fun variantName(type: String, variant: String): String = when (type) {
    "prompt_response" -> if (variant == "reverse") "Reverse card" else "Forward card"
    "cloze" -> "Cloze $variant"
    else -> "Mask $variant"
}

/** How long until something: `in 1 min`, `in 14 min`, `in 2 h`. */
fun inLabel(atMs: Long, nowMs: Long): String {
    val mins = ((atMs - nowMs) / 60_000.0).let { kotlin.math.ceil(it).toLong() }.coerceAtLeast(1)
    return if (mins < 60) "in $mins min" else "in ${(mins / 60.0).roundToInt()} h"
}
