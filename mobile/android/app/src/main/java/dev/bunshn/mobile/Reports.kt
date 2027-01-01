package dev.bunshn.mobile

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.FloatState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import uniffi.bunshn_mobile_core.Answer
import uniffi.bunshn_mobile_core.Ask
import uniffi.bunshn_mobile_core.Doc
import uniffi.bunshn_mobile_core.Filled
import uniffi.bunshn_mobile_core.WholeReport
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.ReportCard
import uniffi.bunshn_mobile_core.Spot
import uniffi.bunshn_mobile_core.WorkerKind
import uniffi.bunshn_mobile_core.ago
import uniffi.bunshn_mobile_core.picked
import uniffi.bunshn_mobile_core.questionPage
import uniffi.bunshn_mobile_core.quietMs
import kotlin.math.abs

private val ROUND = 14.dp

/** "12m" since then, which goes on by itself. */
@Composable
fun since(at: Long): String {
    val text by produceState(ago(at), at) {
        while (true) {
            value = ago(at)
            delay(60_000)
        }
    }
    return text
}

/** What a sub-thread reported. A tap opens it: the rest is an item of its own right under this one, so
 * that the chat stays where it is. */
@Composable
fun ReportHead(card: ReportCard, away: String, onDoc: (Doc) -> Unit, onFold: (Boolean) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val below = if (card.open) 0.dp else ROUND
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(ROUND, ROUND, below, below),
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column(
            Modifier.clickable(onClickLabel = if (card.open) "Fold" else "Show the report", role = Role.Button) { onFold(!card.open) }
                .semantics { stateDescription = (if (card.unread) "New, " else "") + if (card.open) "open" else "folded" }
                .heightIn(min = 48.dp).padding(12.dp, 10.dp),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Icon(
                    painterResource(WorkerKind.SUB_THREAD.icon()), null, Modifier.padding(top = 2.dp).size(18.dp),
                    tint = if (card.unread) colours.onSurface else muted,
                )
                Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        CardTitle(card.title, card.unread, Modifier.weight(1f))
                        card.at?.let { Text(since(it), color = muted, style = MaterialTheme.typography.bodySmall, maxLines = 1) }
                        StateMark(card.state, 0u, card.unread)
                    }
                    CardLine(card.about, if (card.open) "" else card.line, card.unread, card.state.failed())
                }
            }
            val under = Modifier.padding(start = 30.dp, top = 8.dp)
            if (card.question.isNotEmpty() && !card.open) Question(card.question, under)
            card.doc?.let { DocLine(it, away, under, onDoc) }
        }
    }
}

@Composable
fun CardTitle(text: String, strong: Boolean, modifier: Modifier) = Text(
    text, modifier, fontWeight = if (strong) FontWeight.Bold else FontWeight.Normal,
    maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
)

/** The kind, and up to three lines of what it said. */
@Composable
fun CardLine(about: String, line: String, strong: Boolean, failed: Boolean) {
    val colours = MaterialTheme.colorScheme
    Text(
        buildAnnotatedString {
            withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append(about) }
            val tint = when {
                failed -> colours.error
                strong -> colours.onSurface
                else -> colours.onSurfaceVariant
            }
            if (line.isNotEmpty()) withStyle(SpanStyle(tint)) { append(" · $line") }
        },
        color = colours.onSurfaceVariant, maxLines = 3, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall,
    )
}

/** The document that a sub-thread showed. Without the computer (`away`) only a page opens, as this
 * phone may have kept it. */
@Composable
fun DocLine(doc: Doc, away: String, modifier: Modifier, onOpen: (Doc) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val page = doc.spot is Spot.Page
    val opens = away.isEmpty() || page
    Surface(
        modifier.fillMaxWidth(), RoundedCornerShape(10.dp), border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        // Without the computer a tap does nothing, also not to the card around it.
        Row(
            Modifier.clickable(opens, "Open the document", Role.Button) { onOpen(doc) }.heightIn(min = 48.dp).padding(12.dp, 7.dp),
            Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
        ) {
            Icon(painterResource(if (page) R.drawable.sticky_note else R.drawable.file_text), null, Modifier.size(18.dp), tint = muted)
            Column(Modifier.weight(1f)) {
                Text(doc.name, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.bodyMedium)
                Text(
                    if (opens) doc.line else "Opens when $away is back",
                    color = if (opens && doc.written) colours.primary else muted, maxLines = 2, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            if (opens) Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = muted)
        }
    }
}

/** All of a report, under its [ReportHead]. */
@Composable
fun ReportRest(app: App, body: WholeReport, away: String, onDoc: (Doc) -> Unit, onFold: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    Surface(
        // Its upper edge is the lower one of the head.
        Modifier.offset(y = (-1).dp).fillMaxWidth(), RoundedCornerShape(0.dp, 0.dp, ROUND, ROUND), border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column {
            Column(Modifier.padding(14.dp, 12.dp), Arrangement.spacedBy(8.dp)) {
                if (body.text.isNotBlank()) Reply(body.text, app.prefs)
                else Text("It wrote no reply.", color = muted, style = MaterialTheme.typography.bodyMedium)
                Attached(app, body.images, body.files)
                for (doc in body.docs) DocLine(doc, away, Modifier, onDoc)
                if (body.answers.isNotEmpty()) Text(
                    // What the main agent passed on is not the user's word.
                    if (body.answers.any { it.note.isNotEmpty() }) "Answers" else "Your answers", Modifier.padding(top = 4.dp).semantics { heading() }, fontWeight = FontWeight.SemiBold,
                )
                for (given in body.answers) Column(Modifier.semantics(true) {}, Arrangement.spacedBy(2.dp)) {
                    Text(given.question)
                    if (given.answer.isEmpty()) Text("You did not answer", color = muted) else Text(given.answer, fontWeight = FontWeight.SemiBold)
                    if (given.note.isNotEmpty()) Text(given.note, color = muted, style = MaterialTheme.typography.bodySmall)
                }
            }
            HorizontalDivider(color = colours.outlineVariant)
            Row(verticalAlignment = Alignment.CenterVertically) {
                Row(
                    Modifier.clickable(role = Role.Button, onClick = onFold).heightIn(min = 48.dp).padding(horizontal = 14.dp),
                    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
                ) {
                    Icon(painterResource(R.drawable.chevron_up), null, Modifier.size(16.dp), tint = muted)
                    Text("Fold", style = MaterialTheme.typography.bodyMedium)
                }
                Text(
                    if (body.worked.isEmpty()) "" else "Worked ${body.worked}", Modifier.weight(1f).wrapContentWidth(Alignment.End),
                    color = muted, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                )
                body.threadId?.let { id ->
                    Box(
                        Modifier.clickable(role = Role.Button) { if (!app.held()) app.core.open(id) }.heightIn(min = 48.dp).padding(horizontal = 14.dp),
                        Alignment.Center,
                    ) { Text("Open thread", color = colours.primary, style = MaterialTheme.typography.bodyMedium) }
                }
            }
        }
    }
}

/** What the main agent answered for the user. A tap opens the sub-thread, which has all of it, if it is still there. */
@Composable
fun PassedOnLine(app: App, item: Item.PassedOn) = Text(
    item.text,
    Modifier.fillMaxWidth().then(item.threadId?.let { id ->
        Modifier.clickable(onClickLabel = "Open the thread", role = Role.Button) { if (!app.held()) app.core.open(id) }
    } ?: Modifier).heightIn(min = 48.dp).wrapContentHeight(),
    color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
)

/** How far the user has scrolled what is around, in pixels. */
private val LocalScrolled = staticCompositionLocalOf<FloatState> { mutableFloatStateOf(0f) }

/** Around what scrolls (which takes the modifier): for `settled`, to tell what the user moves from what moves by itself. */
@Composable
fun Scrolls(content: @Composable (Modifier) -> Unit) {
    val scrolled = remember { mutableFloatStateOf(0f) }
    val hears = remember {
        object : NestedScrollConnection {
            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                scrolled.floatValue += consumed.y
                return Offset.Zero
            }
        }
    }
    CompositionLocalProvider(LocalScrolled provides scrolled) { content(Modifier.nestedScroll(hears)) }
}

/** Whether what has the modifier has been where it is for a moment: a tap before that may be meant for
 * what was in its place. It starts again with another `key`, and when it moves without the user's finger:
 * for the keyboard, a new row, or the strip. */
@Composable
fun settled(key: Any): Pair<Boolean, Modifier> {
    // The list makes its items before they are in sight.
    var y by remember(key) { mutableFloatStateOf(Float.NaN) }
    var settled by remember(key) { mutableStateOf(false) }
    val scrolled = LocalScrolled.current
    val slack = with(LocalDensity.current) { 8.dp.toPx() }
    LaunchedEffect(key, scrolled) {
        var rests = Float.NaN
        snapshotFlow { y - scrolled.floatValue }.filter { !it.isNaN() && !(abs(it - rests) < slack) }.collectLatest {
            rests = it
            settled = false
            delay(quietMs().toLong())
            settled = true
        }
    }
    return settled to Modifier.onGloballyPositioned { y = it.positionInWindow().y }
}

/** The questions of a request, one at a time: nothing is sent before Submit. `sheet`: it is over the
 * message box, which else shows the recording. */
@Composable
fun Questions(app: App, ask: Ask, online: Boolean, over: Boolean, sheet: Boolean) {
    // The core keeps them, also those from the sheet or another device.
    val begun = remember(ask.id, ask.filled) { app.core.begun(ask.id) ?: ask }
    var picked by remember(begun) { mutableStateOf(begun.questions.map { it.picked }) }
    var typed by remember(begun) { mutableStateOf(begun.questions.map { it.typed }) }
    var at by rememberSaveable(ask.id) { mutableStateOf(questionPage(ask.questions, picked, typed, null).at.toInt()) }
    // What was changed elsewhere is shown before it can be sent.
    val shown = remember(ask.id) { arrayOf(picked to typed) }
    remember(begun) {
        val (picks, words) = shown[0]
        val other = picked.indices.firstOrNull { picked[it] != picks.getOrNull(it) || typed[it] != words.getOrNull(it) }
        if (other != null) at = other
        shown[0] = picked to typed
    }
    val page = remember(ask.questions, picked, typed, at) { questionPage(ask.questions, picked, typed, at.toUInt()) }
    val now = page.at.toInt()
    val question = ask.questions[now]
    val (still, card) = settled(ask.id)
    // Next and Submit are in one place.
    val (sure, buttons) = settled(ask.id to now)
    val dictation = app.dictation
    val keyboard = LocalSoftwareKeyboardController.current
    val mic = rememberLauncherForActivityResult(RequestPermission()) { ok ->
        // The core puts the words in: this card may be out of sight by then.
        if (ok) {
            val box = app.core.messageBox()
            dictation.start { said -> app.core.dictated(ask.id, now.toUInt(), said, box) }
        }
    }
    fun filled() {
        app.typing(ask.id, picked.any { it.isNotEmpty() } || typed.any { it.isNotBlank() })
        shown[0] = picked to typed
        app.core.fill(ask.id, picked, typed)
    }
    fun <T> List<T>.with(value: T) = mapIndexed { i, old -> if (i == now) value else old }
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    Column(card, Arrangement.spacedBy(4.dp)) {
        Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(10.dp), Alignment.CenterVertically) {
            Text(
                question.text, Modifier.weight(1f).semantics { heading() }, fontSize = 15.5.sp, fontWeight = FontWeight.SemiBold,
            )
            if (page.label.isNotEmpty()) Text(page.label, color = muted, style = MaterialTheme.typography.bodySmall)
        }
        for (option in question.options) {
            // Only one counts: what is typed.
            val on = option.label in picked[now] && (question.multi || typed[now].isBlank())
            val pick = { _: Boolean ->
                val then = picked(question, Filled(picked[now], typed[now]), option.label)
                picked = picked.with(then.picked)
                typed = typed.with(then.typed)
                filled()
            }
            Row(
                Modifier.fillMaxWidth().toggleable(on, still && sure && !over, if (question.multi) Role.Checkbox else Role.RadioButton, onValueChange = pick)
                    .heightIn(min = 48.dp).padding(vertical = 4.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                if (question.multi) Checkbox(on, null) else RadioButton(on, null)
                Column(Modifier.weight(1f)) {
                    Text(option.label, style = MaterialTheme.typography.bodyLarge)
                    if (option.about.isNotEmpty()) Text(option.about, color = muted, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        if (question.other) Row(Modifier.heightIn(min = 48.dp), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) {
            Field(
                typed[now], {
                    typed = typed.with(it)
                    filled()
                }, if (question.options.isEmpty()) "Answer" else "Other",
                Modifier.weight(1f),
            )
            if (!over) IconButton({
                keyboard?.hide()
                mic.launch(Manifest.permission.RECORD_AUDIO)
            }, Modifier.size(48.dp), still && !dictation.listening && !dictation.writing) {
                Icon(painterResource(R.drawable.mic), "Dictate an answer", Modifier.size(18.dp), tint = muted)
            }
        }
        if (sheet) {
            if (dictation.listening) Recording(dictation) { dictation.finish(send = false) }
            WritingDown(dictation, null)
            ErrorNote(dictation.error)
        }
        if (!over) Row(buttons.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            val last = now == ask.questions.lastIndex
            // Words that are still being written down belong to the answer.
            val free = sure && still && !dictation.listening && !dictation.writing
            Primary(if (last) "Submit" else "Next", free && if (last) online && page.submit else page.next) {
                if (last) {
                    app.answering -= ask.id
                    app.core.reply(ask.id, picked, typed)
                } else at = now + 1
            }
            if (page.back) TextButton(
                { at = now - 1 }, shape = BOX, colors = ButtonDefaults.textButtonColors(contentColor = colours.onSurface), contentPadding = PADDING,
            ) { Text("Back") }
            Box(Modifier.weight(1f), Alignment.CenterEnd) {
                TextButton(
                    { app.core.answer(ask.id, Answer.NO) }, enabled = online && sure && still, shape = BOX,
                    colors = ButtonDefaults.textButtonColors(contentColor = colours.onSurface), contentPadding = PADDING,
                ) { Text("Decline") }
            }
        }
    }
}
