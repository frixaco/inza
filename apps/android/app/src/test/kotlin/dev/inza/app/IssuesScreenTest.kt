package dev.inza.app

import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithTag
import dev.inza.app.core.AppJson
import dev.inza.app.core.SyncIssues
import dev.inza.app.ui.IssuesContent
import dev.inza.cardview.theme.InzaTheme
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * SYNC §9.5: the device shows the reason and the lost value of a rejected
 * change; the server kept its value, so this device has the only copy.
 * Android showed one row per rejected event with its number only, all in
 * one list item: an import group of thousands of events was one long
 * composition, and what the changes held was not shown.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w411dp-h891dp-xhdpi")
class IssuesScreenTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun aRejectedImportShowsItsReasonOnceAndWhatItHeld() {
        val reason = "record ID over 1024 bytes"
        val rejected = (1..3_000).joinToString(",") { i ->
            """{"event_device":"d","event_seq":$i,"seq":${100 + i},"kind":3,"reason":"$reason",
               "lost":{"record_type":"note","record_id":"me/deck:n$i","fields":[
                 {"field_id":0,"name":"type","value":"prompt_response"},
                 {"field_id":1,"name":"prompt","value":[{"html":"Question <b>$i</b>"}]},
                 {"field_id":2,"name":"answer","value":"Answer $i"}]}}"""
        }
        val issues = AppJson.decodeFromString(SyncIssues.serializer(), """{"rejected":[$rejected,
            {"event_device":"d","event_seq":9,"seq":7,"kind":3,"reason":"another rule"}],"conflicts":[]}""")
        compose.setContent { InzaTheme(false) { IssuesContent(issues) { _, _, _ -> } } }
        compose.onNodeWithTag("issues-list").performScrollToNode(hasText("3,000 changes"))
        compose.onNodeWithText(reason).assertExists()
        compose.onNodeWithText("The 3,000 changes not kept").assertExists()
        compose.onNodeWithText("Prompt: Question 1 · Answer: Answer 1").assertExists()
        compose.onNodeWithTag("issues-list").performScrollToNode(hasText("… and 2,950 more"))
        compose.onNodeWithTag("issues-list").performScrollToNode(hasText("another rule"))
        compose.onNodeWithText("#7").assertExists()
    }
}
