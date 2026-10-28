package dev.inza.app

import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.model.DiffKind
import dev.inza.cardview.model.DiffSegment
import dev.inza.cardview.model.Side
import dev.inza.cardview.model.TypedComparison
import dev.inza.cardview.TypedComparer
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import java.text.Normalizer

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
 * A stand-in for the core's `compare_typed` until the FFI exists, so the
 * gallery can show diff results: trim, NFC, character LCS diff, `extra`
 * before `missing` where both differ. The core stays the reference.
 */
object PreviewTypedComparer : TypedComparer {
    override fun compare(typed: String, expected: String): TypedComparison {
        val a = Normalizer.normalize(typed.trim(), Normalizer.Form.NFC)
        val b = Normalizer.normalize(expected.trim(), Normalizer.Form.NFC)
        val x = a.codePoints().toArray()
        val y = b.codePoints().toArray()
        val lcs = Array(x.size + 1) { IntArray(y.size + 1) }
        for (i in x.indices.reversed()) for (j in y.indices.reversed()) {
            lcs[i][j] = if (x[i] == y[j]) lcs[i + 1][j + 1] + 1 else maxOf(lcs[i + 1][j], lcs[i][j + 1])
        }
        val segments = mutableListOf<DiffSegment>()
        fun push(kind: DiffKind, cp: Int) {
            val s = String(Character.toChars(cp))
            val last = segments.lastOrNull()
            if (last != null && last.kind == kind) segments[segments.size - 1] = last.copy(text = last.text + s)
            else segments += DiffSegment(kind, s)
        }
        var i = 0
        var j = 0
        val extra = mutableListOf<Int>()
        val missing = mutableListOf<Int>()
        fun flush() {
            extra.forEach { push(DiffKind.Extra, it) }
            missing.forEach { push(DiffKind.Missing, it) }
            extra.clear(); missing.clear()
        }
        while (i < x.size || j < y.size) {
            when {
                i < x.size && j < y.size && x[i] == y[j] -> { flush(); push(DiffKind.Same, x[i]); i++; j++ }
                j < y.size && (i == x.size || lcs[i][j + 1] >= lcs[i + 1][j]) -> missing += y[j++]
                else -> extra += x[i++]
            }
        }
        flush()
        return TypedComparison(a, b, a == b, segments)
    }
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
