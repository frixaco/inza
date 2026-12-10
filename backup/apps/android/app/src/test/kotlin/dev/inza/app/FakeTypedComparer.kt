package dev.inza.app

import dev.inza.cardview.TypedComparer
import dev.inza.cardview.model.DiffKind
import dev.inza.cardview.model.DiffSegment
import dev.inza.cardview.model.TypedComparison
import java.text.Normalizer

/**
 * The JVM screenshot tests cannot load the native core, so they compare
 * typed answers with this fake of `compare_typed`: trim, NFC, character LCS
 * diff, `extra` before `missing` where both differ. The app uses the core.
 */
object FakeTypedComparer : TypedComparer {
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
