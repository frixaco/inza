package dev.inza.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.inza.app.core.DeckPreset
import dev.inza.app.core.DeckView
import dev.inza.app.core.LeechAction
import dev.inza.app.core.PresetView
import dev.inza.app.core.QueueOrder
import dev.inza.app.core.UserError
import dev.inza.app.core.toUserError
import dev.inza.app.ui.components.Btn
import dev.inza.app.ui.components.BtnKind
import dev.inza.app.ui.components.BtnSize
import dev.inza.app.ui.components.Centered
import dev.inza.app.ui.components.Divider
import dev.inza.app.ui.components.EmptyState
import dev.inza.app.ui.components.ErrorText
import dev.inza.app.ui.components.Field
import dev.inza.app.ui.components.NumberField
import dev.inza.app.ui.components.Panel
import dev.inza.app.ui.components.Picker
import dev.inza.app.ui.components.Screen
import dev.inza.app.ui.components.SectionHeading
import dev.inza.app.ui.components.Segmented
import dev.inza.app.ui.components.SettingRow
import dev.inza.app.ui.components.Switch
import dev.inza.app.ui.components.T
import dev.inza.app.ui.components.Type
import dev.inza.cardview.theme.LocalInzaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import java.util.Locale
import kotlin.math.roundToInt

/** Steps as the learner writes them: `1m 10m`, `30m 1h 1d`. */
fun stepsText(minutes: List<Float>): String = minutes.joinToString(" ") { m ->
    when {
        m >= 1_440 && m % 1_440 == 0f -> "${(m / 1_440).toInt()}d"
        m >= 60 && m % 60 == 0f -> "${(m / 60).toInt()}h"
        m < 1 -> "${(m * 60).roundToInt()}s"
        m % 1 == 0f -> "${m.toInt()}m"
        else -> String.format(Locale.ROOT, "%.1fm", m)
    }
}

/** Parses [stepsText]'s form; a bare number is minutes. Null when a step is not a positive time. */
fun parseSteps(text: String): List<Float>? = text.trim().split(Regex("[\\s,]+")).filter { it.isNotEmpty() }.map { step ->
    val unit = step.last().takeIf { it.isLetter() }
    val n = (if (unit == null) step else step.dropLast(1)).toFloatOrNull()?.takeIf { it > 0 } ?: return null
    when (unit?.lowercaseChar()) {
        null, 'm' -> n
        's' -> n / 60
        'h' -> n * 60
        'd' -> n * 1_440
        else -> return null
    }
}

@Composable
fun DeckOptionsScreen(ctx: ScreenContext, deckId: String) {
    val loaded by ctx.graph.core.observe(deckId) {
        val deck = deck(deckId)
        val sharing = decks().count { it.preset == deck.preset }
        Triple(deck, deckPreset(deckId), sharing)
    }
    val data = loaded.value
    when {
        data != null -> {
            val (deck, preset, sharing) = data
            // A save or a separation changes the preset's ID or values: start the form again from them.
            androidx.compose.runtime.key(preset) { DeckOptions(ctx, deck, preset, sharing) }
        }
        loaded.error != null -> Screen("Options", ctx.nav::pop, "deck-options") { Centered { ErrorText(loaded.error!!) } }
        else -> Screen("Options", ctx.nav::pop, "deck-options") { EmptyState("Loading…") }
    }
}

@Composable
private fun DeckOptions(ctx: ScreenContext, deck: DeckView, saved: PresetView, sharing: Int) {
    val c = LocalInzaColors.current
    val core = ctx.graph.core
    val scope = rememberCoroutineScope()
    var view by remember { mutableStateOf(saved) }
    var learning by remember { mutableStateOf(stepsText(saved.preset.learningStepsMins)) }
    var relearning by remember { mutableStateOf(stepsText(saved.preset.relearningStepsMins)) }
    var error by remember { mutableStateOf<UserError?>(null) }
    var busy by remember { mutableStateOf(false) }
    var optimized by remember { mutableStateOf<String?>(null) }
    val p = view.preset
    fun edit(change: DeckPreset.() -> DeckPreset) {
        view = view.copy(preset = p.change())
    }
    val learnSteps = parseSteps(learning)
    val relearnSteps = parseSteps(relearning)
    val candidate = view.copy(preset = p.copy(learningStepsMins = learnSteps ?: p.learningStepsMins, relearningStepsMins = relearnSteps ?: p.relearningStepsMins))
    val valid = learnSteps != null && relearnSteps != null
    val dirty = candidate != saved

    fun run(block: suspend () -> Unit) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                block()
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.toUserError()
            } finally {
                busy = false
            }
        }
    }

    Screen("Options · ${deck.title}", ctx.nav::pop, "deck-options", actions = {
        Btn("Save", { run { core.setPreset(candidate); ctx.notify("Saved the options.") } }, kind = BtnKind.Solid, size = BtnSize.Sm, enabled = dirty && valid && !busy)
    }) {
        Column(Modifier.fillMaxSize().imePadding().verticalScroll(rememberScrollState())) {
            Centered {
                error?.let {
                    Spacer(Modifier.height(8.dp))
                    ErrorText(it)
                }
                if (sharing > 1) {
                    Spacer(Modifier.height(8.dp))
                    Panel {
                        SettingRow("Shared by ${count(sharing, "deck")}", "“${saved.name}”: a change here changes every deck that uses it.") {
                            Btn("Use own options", { run { core.separatePreset(deck, candidate); ctx.notify("${deck.title} has its own options now.") } }, size = BtnSize.Sm, enabled = !busy)
                        }
                    }
                }

                SectionHeading("Daily limits")
                Panel {
                    SettingRow("New cards", "New cards introduced per day.") {
                        NumberField(p.newPerDay, { v -> edit { copy(newPerDay = v!!) } }, 0..9_999, "/ day", "New cards per day")
                    }
                    Divider()
                    SettingRow("Reviews", "Reviews shown per day at most.") {
                        NumberField(p.reviewsPerDay, { v -> edit { copy(reviewsPerDay = v!!) } }, 0..99_999, "/ day", "Reviews per day")
                    }
                }

                SectionHeading("Steps", "Waits between answers while a card is learned. Write them like 1m 10m 1h.")
                Panel {
                    SettingRow("Learning steps", if (learnSteps == null) "Each step is a time, such as 10m or 1d." else null, hintColor = c.againInk) {
                        Field(learning, { learning = it }, "1m 10m", Modifier.width(140.dp), mono = true)
                    }
                    Divider()
                    SettingRow("Relearning steps", if (relearnSteps == null) "Each step is a time, such as 10m or 1d." else "After a review is forgotten.", hintColor = if (relearnSteps == null) c.againInk else null) {
                        Field(relearning, { relearning = it }, "10m", Modifier.width(140.dp), mono = true)
                    }
                    Divider()
                    SettingRow("Maximum interval", "The longest wait between reviews.") {
                        NumberField(p.maximumIntervalDays, { v -> edit { copy(maximumIntervalDays = v!!) } }, 1..36_500, "days", "Maximum interval in days")
                    }
                }

                SectionHeading("Memory")
                Panel {
                    SettingRow("Desired retention", "The share of reviews you want to remember. Higher means more reviews.") {
                        NumberField((p.desiredRetention * 100).roundToInt(), { v -> edit { copy(desiredRetention = v!! / 100f) } }, 70..99, "%", "Desired retention in percent")
                    }
                    Divider()
                    val trained = p.fsrsParameters.isNotEmpty()
                    SettingRow("Train on your reviews", optimized ?: if (trained) "Trained parameters in use." else "Uses the default parameters until trained.") {
                        Btn("Train", {
                            run {
                                val r = core.optimize(saved.id)
                                optimized = when {
                                    r.improved -> "Trained on ${count(r.reviewCount, "review")}. Log loss ${"%.3f".format(r.logLossBefore)} → ${"%.3f".format(r.logLossAfter)}."
                                    else -> "Trained on ${count(r.reviewCount, "review")}; the parameters in use are as good, so they stay."
                                }
                            }
                        }, size = BtnSize.Sm, enabled = !busy && !dirty)
                    }
                }

                SectionHeading("Leeches", "A card you keep forgetting.")
                Panel {
                    SettingRow("Leech after", "Lapses before a card counts as a leech.") {
                        NumberField(p.leechThreshold, { v -> edit { copy(leechThreshold = v!!) } }, 1..99, "lapses", "Leech threshold")
                    }
                    Divider()
                    SettingRow("Then") {
                        Segmented(listOf(LeechAction.Tag to "Tag it", LeechAction.Suspend to "Suspend it"), p.leechAction, { edit { copy(leechAction = it) } })
                    }
                }

                SectionHeading("Burying", "Hides a card's siblings from the same note until tomorrow.")
                Panel {
                    SettingRow("New siblings") { Switch(p.buryNew, { edit { copy(buryNew = it) } }, "Bury new siblings") }
                    Divider()
                    SettingRow("Review siblings") { Switch(p.buryReviews, { edit { copy(buryReviews = it) } }, "Bury review siblings") }
                    Divider()
                    SettingRow("Learning siblings", "Interday learning only.") { Switch(p.buryInterdayLearning, { edit { copy(buryInterdayLearning = it) } }, "Bury interday learning siblings") }
                }

                SectionHeading("Order")
                Panel {
                    SettingRow("New cards") { Picker(QueueOrder.newGatherOptions, p.order.newGather, { edit { copy(order = order.copy(newGather = it)) } }, "New cards") }
                    Divider()
                    SettingRow("Reviews") { Picker(QueueOrder.reviewOrderOptions, p.order.reviewOrder, { edit { copy(order = order.copy(reviewOrder = it)) } }, "Reviews") }
                    Divider()
                    SettingRow("New with reviews") { Picker(QueueOrder.mixOptions, p.order.newReviewMix, { edit { copy(order = order.copy(newReviewMix = it)) } }, "New with reviews") }
                    Divider()
                    SettingRow("Learning with reviews") { Picker(QueueOrder.mixOptions, p.order.interdayLearningMix, { edit { copy(order = order.copy(interdayLearningMix = it)) } }, "Learning with reviews") }
                }

                SectionHeading("Media")
                Panel {
                    SettingRow("Play audio and video by themselves", "In content order, on each side. Replay plays them again.") {
                        Switch(view.autoplay, { view = view.copy(autoplay = it) }, "Autoplay")
                    }
                }
                if (dirty) {
                    Spacer(Modifier.height(16.dp))
                    T("Unsaved changes.", Type.small, c.ink3)
                }
                Spacer(Modifier.height(48.dp))
            }
        }
    }
}
