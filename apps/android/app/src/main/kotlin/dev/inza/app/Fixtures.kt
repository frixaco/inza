package dev.inza.app

import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.model.Side
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer

/** One entry of a crates/render `<name>.expected.json`. */
@Serializable
data class RenderedSide(val variant: String, val side: Side, val card: Card)

/** A fixture note and every card side it renders to. */
data class Fixture(val name: String, val sides: List<RenderedSide>)

fun parseFixture(name: String, json: String): Fixture =
    Fixture(name, CardJson.decodeFromString(ListSerializer(RenderedSide.serializer()), json))

/** Loads the fixtures the Gradle task copied into `assets/fixtures`. */
fun loadAssetFixtures(assets: android.content.res.AssetManager): List<Fixture> =
    assets.list("fixtures").orEmpty().filter { it.endsWith(".json") }.sorted().map { file ->
        parseFixture(file.removeSuffix(".json"), assets.open("fixtures/$file").bufferedReader().use { it.readText() })
    }

/**
 * What the gallery shows as the learner's typed text on a back: the expected
 * answer with one character dropped (a typical slip), so the diff is visible.
 * Odd slots are typed correctly, so both result states show.
 */
fun demoTyped(card: Card): Map<Int, String> = card.typed.mapNotNull { slot ->
    val expected = slot.expected ?: return@mapNotNull null
    val cps = expected.codePoints().toArray()
    val text = if (slot.slot % 2 == 1 || cps.size < 2) expected else {
        val drop = cps.size / 2
        cps.filterIndexed { k, _ -> k != drop }.joinToString("") { String(Character.toChars(it)) }
    }
    slot.slot to text
}.toMap()
