package dev.inza.app.ui.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import dev.inza.app.core.UserError
import dev.inza.cardview.theme.InzaFonts
import dev.inza.cardview.theme.InzaTokens
import dev.inza.cardview.theme.LocalInzaColors

/** True while a hardware keyboard is attached: buttons then show their shortcuts. */
val LocalHardwareKeyboard = staticCompositionLocalOf { false }

/** The width from which screens use two panes (tablets, unfolded foldables). */
val TwoPaneWidth = 840.dp

/** The widest a column of reading content gets. */
private val ContentWidth = 760.dp

/** A screen: its top bar above its content. */
@Composable
fun Screen(
    title: String?,
    onBack: (() -> Unit)?,
    tag: String,
    backLabel: String = "Back",
    actions: @Composable RowScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(Modifier.fillMaxSize().testTag(tag)) {
        TopBar(title, onBack, backLabel = backLabel, actions = actions)
        content()
    }
}

/** A screen's top bar: back (or the brand), title, actions. */
@Composable
fun TopBar(title: String?, onBack: (() -> Unit)?, modifier: Modifier = Modifier, backLabel: String = "Back", actions: @Composable RowScope.() -> Unit = {}) {
    val c = LocalInzaColors.current
    Row(
        modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        when {
            onBack != null -> BackButton(backLabel, onBack)
            title == null -> Box(Modifier.padding(start = 8.dp)) { Brand() }
        }
        Box(Modifier.weight(1f).padding(horizontal = 8.dp)) {
            if (title != null) T(title, Type.bar, c.ink, Modifier.semantics { heading() }, maxLines = 1)
        }
        actions()
    }
}

/** A ghost button with a chevron, named after where it goes. */
@Composable
private fun BackButton(label: String, onClick: () -> Unit) {
    val c = LocalInzaColors.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        Modifier
            .focusRing(focused, c.focus, InzaTokens.r3)
            .heightIn(min = 44.dp)
            .clip(shape)
            .clickable(interaction, indication = null, role = Role.Button, onClickLabel = "Back to $label", onClick = onClick)
            .padding(start = 6.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Chevron(c.ink2)
        T(label, Type.legend.copy(fontSize = 15.sp, lineHeight = 20.sp), c.ink2, maxLines = 1)
    }
}

/** A chevron pointing left. */
@Composable
private fun Chevron(color: Color) {
    Canvas(Modifier.size(18.dp)) {
        val w = size.width
        val stroke = 1.75.dp.toPx()
        drawLine(color, Offset(w * 0.62f, w * 0.22f), Offset(w * 0.34f, w * 0.5f), stroke, StrokeCap.Round)
        drawLine(color, Offset(w * 0.34f, w * 0.5f), Offset(w * 0.62f, w * 0.78f), stroke, StrokeCap.Round)
    }
}

/** The brand: a small orange mark and the name. */
@Composable
private fun Brand() {
    val c = LocalInzaColors.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(10.dp).background(c.orange, RoundedCornerShape(3.dp)))
        Spacer(Modifier.width(8.dp))
        T("Inza", TextStyle(fontFamily = InzaFonts.ui, fontWeight = FontWeight.SemiBold, fontSize = 17.sp), c.ink)
    }
}

/** A column with the phone gutter, at most [max] wide, centered. */
@Composable
fun Centered(modifier: Modifier = Modifier, max: Dp = ContentWidth, content: @Composable ColumnScope.() -> Unit) {
    Box(modifier.fillMaxWidth(), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.widthIn(max = max).fillMaxWidth().padding(horizontal = 16.dp), content = content)
    }
}

/** A bordered group of rows on the surface. */
@Composable
fun Panel(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r4)
    Column(
        modifier
            .fillMaxWidth()
            .background(c.surface, shape)
            .border(1.dp, c.line, shape)
            .padding(horizontal = 16.dp, vertical = 4.dp),
        content = content,
    )
}

/** `.setting`: a name, a hint, and a control. */
@Composable
fun SettingRow(name: String, hint: String? = null, modifier: Modifier = Modifier, hintColor: Color? = null, control: @Composable RowScope.() -> Unit = {}) {
    val c = LocalInzaColors.current
    Row(
        modifier.fillMaxWidth().heightIn(min = 64.dp).padding(vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            T(name, Type.name, c.ink)
            if (hint != null) T(hint, Type.small, hintColor ?: c.ink3)
        }
        control()
    }
}

/** A section heading above a panel, with an optional line under it. */
@Composable
fun SectionHeading(text: String, hint: String? = null) {
    val c = LocalInzaColors.current
    Spacer(Modifier.height(28.dp))
    T(text, Type.heading, c.ink, Modifier.semantics { heading() })
    if (hint != null) T(hint, Type.small, c.ink3)
    Spacer(Modifier.height(10.dp))
}

@Composable
fun Divider(modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().height(1.dp).background(LocalInzaColors.current.line))
}

/** The tablet layout: a list pane beside a detail pane, divided by a hairline. */
@Composable
fun TwoPane(listWidth: Dp = 400.dp, list: @Composable BoxScope.() -> Unit, detail: @Composable BoxScope.() -> Unit) {
    Row(Modifier.fillMaxSize()) {
        Box(Modifier.width(listWidth).fillMaxHeight(), content = list)
        Box(Modifier.width(1.dp).fillMaxHeight().background(LocalInzaColors.current.line))
        Box(Modifier.weight(1f).fillMaxHeight(), content = detail)
    }
}

/** A quiet message in the middle of an empty area, with an optional action. */
@Composable
fun EmptyState(title: String, text: String? = null, modifier: Modifier = Modifier, action: (@Composable () -> Unit)? = null) {
    val c = LocalInzaColors.current
    Column(
        modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        T(title, Type.heading, c.ink, align = TextAlign.Center)
        if (text != null) {
            Spacer(Modifier.height(6.dp))
            T(text, Type.body, c.ink2, Modifier.widthIn(max = 420.dp), align = TextAlign.Center)
        }
        if (action != null) {
            Spacer(Modifier.height(20.dp))
            action()
        }
    }
}

/** An error in the Again ink, with each deck problem and its fix. */
@Composable
fun ErrorText(error: UserError, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        T(error.message, Type.small, c.againInk)
        for (p in error.problems.take(20)) {
            Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                if (p.place.isNotEmpty()) T(p.place, Type.mono, c.ink3)
                T(p.message, Type.small, c.ink)
                p.fix?.let { T("→ $it", Type.mono, c.goodInk) }
            }
        }
        if (error.problems.size > 20) T("and ${error.problems.size - 20} more problems", Type.small, c.ink3)
    }
}

/**
 * Where the notice bar may go: the window y (px) of the app's bottom edge,
 * and the top of a bottom action a screen shows (Show answer, the grades),
 * which a notice must not cover. Each screen marks its own action with
 * [keepClearOfNotices]; a screen without one lets the notice sit low.
 */
class NoticeSpace {
    internal var appBottomPx by mutableFloatStateOf(0f)
    internal var actionTopPx by mutableStateOf<Float?>(null)

    /** The space under the notice bar. */
    @Composable
    fun bottom(): Dp {
        val top = actionTopPx ?: return 16.dp
        return with(LocalDensity.current) { (appBottomPx - top).coerceAtLeast(0f).toDp() } + 8.dp
    }
}

val LocalNoticeSpace = staticCompositionLocalOf { NoticeSpace() }

/** The app's area, for [NoticeSpace]. */
fun Modifier.noticeArea(space: NoticeSpace): Modifier =
    onGloballyPositioned { space.appBottomPx = it.boundsInWindow().bottom }

/** Marks a bottom action that the notice bar stays above, for as long as it is shown. */
@Composable
fun Modifier.keepClearOfNotices(): Modifier {
    val space = LocalNoticeSpace.current
    DisposableEffect(space) { onDispose { space.actionTopPx = null } }
    return onGloballyPositioned { space.actionTopPx = it.boundsInWindow().top }
}

/** A dialog on a surface panel (the card's corners and hairline), at most 420 dp wide; [modifier] goes inside the panel. */
@Composable
fun DialogPanel(
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    verticalArrangement: Arrangement.Vertical = Arrangement.Top,
    content: @Composable ColumnScope.() -> Unit,
) {
    Dialog(onDismissRequest = onDismiss) {
        val c = LocalInzaColors.current
        val shape = RoundedCornerShape(InzaTokens.r4)
        Column(
            Modifier
                .widthIn(max = 420.dp)
                .fillMaxWidth()
                .shadow(12.dp, shape)
                .background(c.surface, shape)
                .border(1.dp, c.line, shape)
                .then(modifier),
            verticalArrangement = verticalArrangement,
            content = content,
        )
    }
}

/** A short message at the bottom of the screen, with an optional action such as Undo. */
@Composable
fun NoticeBar(text: String, action: Pair<String, () -> Unit>?, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        modifier
            .widthIn(max = 560.dp)
            .shadow(8.dp, shape)
            .background(c.ink, shape)
            .heightIn(min = 48.dp)
            .padding(start = 16.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        T(text, Type.small, c.bg, Modifier.weight(1f, fill = false).padding(vertical = 12.dp))
        if (action != null) {
            Box(
                Modifier
                    .heightIn(min = 44.dp)
                    .clip(shape)
                    .clickable(role = Role.Button, onClick = action.second)
                    .padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center,
            ) {
                T(action.first, Type.legend.copy(fontSize = 14.sp), c.bg)
            }
        } else {
            Spacer(Modifier.width(12.dp))
        }
    }
}

/** A dot in a queue or grade color (`.led`). */
@Composable
fun Led(color: Color) {
    Box(Modifier.size(6.dp).background(color, CircleShape))
}

/** `.notice--warn`: what the last action did besides the obvious (a leech, an undo), with Dismiss. */
@Composable
fun DismissibleNotice(text: String, onDismiss: () -> Unit, modifier: Modifier = Modifier) {
    val c = LocalInzaColors.current
    val shape = RoundedCornerShape(InzaTokens.r3)
    Row(
        modifier
            .background(c.surface, shape)
            .border(1.dp, c.hard.copy(alpha = 0.5f).compositeOver(c.line), shape)
            .padding(start = 16.dp, end = 4.dp, top = 4.dp, bottom = 4.dp)
            .semantics { liveRegion = LiveRegionMode.Polite },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        T(text, Type.small, c.ink, Modifier.weight(1f).padding(vertical = 8.dp))
        Btn("Dismiss", onDismiss, kind = BtnKind.Ghost, size = BtnSize.Sm)
    }
}
