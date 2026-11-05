package dev.inza.app

import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.unit.dp
import dev.inza.cardview.CardView
import dev.inza.cardview.model.Card
import dev.inza.cardview.model.CardJson
import dev.inza.cardview.theme.InzaTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * A note of 450 KB holds 90 000 table cells, each with a colspan up to
 * 1000 (the core's cut). The painter laid out every cell; a card face now
 * draws at most 2000 cells and says how many more there are, as desktop
 * and iOS do.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class HugeTableTest {
    @get:Rule
    val compose = createComposeRule()

    private fun table(cells: Int, colspan: Int): String {
        val row = (0 until cells).joinToString(",") { i ->
            """{"blocks":[{"inlines":[{"text":"x","type":"text"}],"type":"paragraph"}],"colspan":$colspan,"column":${i * colspan},"header":false,"rowspan":1}"""
        }
        return """{"type":"table","body":[{"cells":[$row]}],"columns":${cells * colspan}}"""
    }

    private fun card(vararg tables: String): Card = CardJson.decodeFromString(
        Card.serializer(),
        """{"front":[],"answer":[{"field":"answer","type":"content","parts":[{"key":"answer[0]","blocks":[${tables.joinToString(",")}]}]}],
           "front_size":"sentence","note_type":"prompt_response","side":"back","variant":""}""",
    )

    @Test
    fun aCardDrawsAtMost2000TableCells() {
        val card = card(table(2_500, 1_000), table(100, 1))
        compose.setContent { InzaTheme(false) { CardView(card, Modifier.width(400.dp), hooks = testHooks) } }
        assertEquals(2_000, compose.onAllNodesWithText("x").fetchSemanticsNodes().size)
        compose.onNodeWithText("500 more cells of this table are not shown.").assertExists()
        compose.onNodeWithText("100 more cells of this table are not shown.").assertExists()
    }
}
