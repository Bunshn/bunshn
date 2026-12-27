package dev.bunshn.mobile

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.CompletionKind
import uniffi.bunshn_mobile_core.Hold
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Queued
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Task
import uniffi.bunshn_mobile_core.TaskState

/** What the agent is on: its subagents, and the task in hand of its plan. A tap shows all of both. */
@Composable
private fun Progress(agents: List<String>, tasks: List<Task>) {
    if (agents.isEmpty() && tasks.isEmpty()) return
    var open by rememberSaveable { mutableStateOf(false) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val line = @Composable { icon: Int, text: String, now: Boolean, count: String ->
        Row(
            Modifier.heightIn(min = 26.dp).padding(horizontal = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            val style = MaterialTheme.typography.bodyMedium
            Icon(painterResource(icon), null, Modifier.size(16.dp), tint = muted)
            Text(
                text, Modifier.weight(1f), if (now) MaterialTheme.colorScheme.onSurface else muted, style = style,
                fontWeight = if (now) FontWeight.Medium else null, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            Text(count, color = muted, style = style)
        }
    }
    Column(Modifier.fillMaxWidth().clickable(onClickLabel = if (open) "Show less" else "Show all") { open = !open }) {
        for ((i, agent) in (if (open) agents else agents.take(1)).withIndex()) {
            line(R.drawable.bot, agent, true, if (i == 0 && agents.size > 1) "${agents.size}" else "")
        }
        if (tasks.isEmpty()) return@Column
        val count = "${tasks.count { it.state == TaskState.DONE }}/${tasks.size}"
        if (!open) {
            val now = tasks.firstOrNull { it.state == TaskState.ACTIVE } ?: tasks.first { it.state != TaskState.DONE }
            line(R.drawable.layers, now.text, true, count)
        } else for ((i, task) in tasks.withIndex()) {
            val icon = when (task.state) {
                TaskState.DONE -> R.drawable.circle_check
                TaskState.ACTIVE -> R.drawable.circle_dot
                TaskState.PENDING -> R.drawable.circle
            }
            line(icon, task.text, task.state == TaskState.ACTIVE, if (i == 0) count else "")
        }
    }
}

/** Messages that wait for the end of the turn. A tap takes one back into the message box, which is
 * right under them unless `alone`. */
@Composable
private fun Queue(app: App, waits: List<Queued>, online: Boolean, alone: Boolean) {
    if (waits.isEmpty()) return
    val colours = MaterialTheme.colorScheme
    val low = if (alone) 14.dp else 0.dp
    Surface(
        Modifier.fillMaxWidth().padding(horizontal = 6.dp), RoundedCornerShape(14.dp, 14.dp, low, low),
        color = Color.Transparent, contentColor = colours.onSurfaceVariant,
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column(Modifier.heightIn(max = 150.dp).verticalScroll(rememberScrollState())) {
            waits.forEachIndexed { i, message ->
                if (i > 0) HorizontalDivider(color = colours.outlineVariant)
                Row(
                    Modifier.clickable(online, "Edit") { app.core.unqueue(message.id, true) }.height(42.dp).padding(start = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        message.text, Modifier.weight(1f), fontSize = 14.5.sp, maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Icon(
                        painterResource(R.drawable.x), "Do not send",
                        Modifier.clickable(online, role = Role.Button) { app.core.unqueue(message.id, false) }.size(42.dp).padding(13.dp),
                    )
                }
            }
        }
    }
}

/** The round buttons at the end of the message box. */
@Composable
private fun RoundButton(icon: Int, what: String, enabled: Boolean, quiet: Boolean = false, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    FilledIconButton(
        onClick, Modifier.size(44.dp), enabled, CircleShape,
        if (quiet) IconButtonDefaults.filledIconButtonColors(colours.surfaceContainerHigh, colours.onSurface)
        else IconButtonDefaults.filledIconButtonColors(),
    ) { Icon(painterResource(icon), what, Modifier.size(if (quiet) 16.dp else 20.dp)) }
}

/** The mic is on: what it hears, and the two ways to end. */
@Composable
fun Recording(dictation: Dictation, onDrop: () -> Unit = { dictation.stop() }, onDone: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Canvas(Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 4.dp).height(34.dp)) {
        val (step, bar) = 8.dp.toPx() to 4.dp.toPx()
        val count = (size.width / step).toInt()
        val levels = dictation.levels
        repeat(count) { i ->
            val high = bar + (size.height - bar) * (levels.getOrNull(levels.size - count + i) ?: 0f)
            drawRoundRect(
                colours.primary, Offset(i * step + (step - bar) / 2, (size.height - high) / 2), Size(bar, high),
                CornerRadius(bar / 2),
            )
        }
    }
    Row(
        Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(BIG), contentAlignment = Alignment.Center) {
            IconButton(onDrop) {
                Icon(painterResource(R.drawable.x), "Throw the recording away", tint = colours.onSurfaceVariant)
            }
        }
        FilledIconButton(
            onDone, Modifier.size(BIG).drawBehind { drawCircle(colours.primary.copy(alpha = .25f), size.minDimension / 2 + 8.dp.toPx()) },
        ) { Icon(painterResource(R.drawable.check), "Finish", Modifier.size(36.dp)) }
        Text(
            "%d:%02d".format(dictation.seconds / 60, dictation.seconds % 60), Modifier.width(BIG),
            color = colours.onSurfaceVariant, textAlign = TextAlign.Center, style = LocalTextStyle.current.copy(fontFeatureSettings = "tnum"),
        )
    }
}

private val BIG = 72.dp

/** The buttons beside the mic, as wide on both sides. */
private val SIDE = 92.dp

/** What the harness has for the `/`, `$` or `@` word at the cursor. `onPick` gets the new text, and
 * where the cursor goes in it. */
@Composable
private fun Completions(app: App, draft: String, cursor: Int, onPick: (String, Int) -> Unit) {
    val word = remember(draft, cursor) { app.core.completing(draft, cursor.toUInt()) } ?: return
    LaunchedEffect(word.start) { app.core.askCommands() }
    val version = app.changes()
    val now = remember(draft, cursor, version) { app.core.completing(draft, cursor.toUInt()) } ?: return
    if (now.items.isEmpty() && !now.loading) return
    val colours = MaterialTheme.colorScheme
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        val style = MaterialTheme.typography.bodyMedium
        if (now.items.isEmpty()) {
            Text("Loading…", Modifier.padding(horizontal = 14.dp, vertical = 11.dp), colours.onSurfaceVariant, style = style)
        } else LazyColumn(Modifier.heightIn(max = 190.dp)) {
            items(now.items) { its ->
                Row(
                    Modifier.fillMaxWidth().clickable(role = Role.Button) {
                        val put = its.text + " "
                        // A space that is there already is not doubled.
                        val rest = draft.substring(now.end.toInt()).removePrefix(" ")
                        val start = now.start.toInt()
                        onPick(draft.substring(0, start) + put + rest, start + put.length)
                    }.height(42.dp).padding(horizontal = 14.dp),
                    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
                ) {
                    val icon = when (its.kind) {
                        CompletionKind.COMMAND -> R.drawable.terminal
                        CompletionKind.SKILL -> R.drawable.sparkles
                        CompletionKind.AGENT -> R.drawable.bot
                    }
                    Icon(painterResource(icon), null, Modifier.size(16.dp), tint = colours.onSurfaceVariant)
                    Text(its.text, Modifier.widthIn(max = 220.dp), style = style, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (its.about.isNotEmpty()) Text(
                        its.about, Modifier.weight(1f), colours.onSurfaceVariant, style = style,
                        maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/** What was said is on its way to text, or waits for something. */
@Composable
fun ColumnScope.WritingDown(dictation: Dictation, hold: Hold?, onDrop: () -> Unit = dictation::forget) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    if (dictation.writing && hold != null) {
        val why = if (hold is Hold.Failed) hold.why.trimEnd('.')
        else "Your computer is downloading the speech model, once (680 MB)"
        Note(if (hold is Hold.Failed) R.drawable.circle_alert else R.drawable.download, "$why. Your words are kept.") {
            IconButton(onDrop, Modifier.size(32.dp)) {
                Icon(painterResource(R.drawable.x), "Throw the recording away", Modifier.size(16.dp), tint = muted)
            }
        }
    } else if (dictation.writing) {
        Row(
            Modifier.align(Alignment.CenterHorizontally).height(34.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Spinner()
            Text("Writing it down", color = muted, style = MaterialTheme.typography.bodyMedium)
            // Without a connection this waits, and no computer can be switched to meanwhile.
            IconButton(onDrop, Modifier.size(32.dp)) {
                Icon(painterResource(R.drawable.x), "Throw the recording away", Modifier.size(16.dp), tint = muted)
            }
        }
    }
}

/** The bottom of a chat: a big mic, or the text box when asked for or when there is text to check. */
@Composable
fun Composer(
    app: App,
    chat: Chat,
    draft: String,
    link: Link,
    error: String,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
) {
    val dictation = app.dictation
    val recording = dictation.listening
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    // A dark screen would mute the mic.
    LocalView.current.keepScreenOn = recording
    var typing by rememberSaveable { mutableStateOf(!app.prefs.voiceFirst) }
    // The user asked for the text box, so its keyboard comes with it.
    var wanted by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    var cursor by remember { mutableIntStateOf(0) }
    // A text that was completed, and where the cursor goes in it.
    var completed by remember { mutableStateOf("" to 0) }
    // Dictated text shows up for a check before it is sent, unless it goes by itself.
    val waits = chat.waits.isNotEmpty()
    LaunchedEffect(draft, waits) { if (draft.isNotBlank() && !waits) typing = true }
    val picker = (LocalContext.current as MainActivity).picker
    var attaching by remember { mutableStateOf(false) }
    if (attaching) AttachSheet(picker) { attaching = false }
    val copying = app.copying.containsValue(chat.key)
    val plus = @Composable { size: Modifier ->
        IconButton({
            keyboard?.hide()
            attaching = true
        }, size) { Icon(painterResource(R.drawable.plus), "Attach", tint = muted) }
    }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { if (it) dictation.start() }
    val listen = {
        keyboard?.hide()
        mic.launch(Manifest.permission.RECORD_AUDIO)
    }
    val online = link == Link.Online
    val working = chat.status != Status.IDLE
    val stop = @Composable {
        // A new thread has no turn to stop until its first message has made it.
        RoundButton(R.drawable.stop, "Stop", online && chat.threadId.isNotEmpty(), quiet = true) { app.core.stop() }
    }
    Column(
        Modifier.windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
            .padding(horizontal = 14.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Progress(chat.agents, chat.tasks)
        LinkNote(app, link)
        ErrorNote(error)
        WritingDown(dictation, chat.hold)
        // While the mic is on, a text that the words will follow stays in sight.
        val box = typing && (!recording || draft.isNotBlank())
        if (waits) Note(R.drawable.list_end, if (box) chat.waits else "“${draft.trim()}”\n${chat.waits}") {
            IconButton({ app.core.holdBack() }, Modifier.size(32.dp)) {
                Icon(painterResource(R.drawable.x), "Do not send yet", Modifier.size(16.dp), tint = muted)
            }
        }
        chat.setup?.let { Choices(app, it, chat.project, online) }
        if (box && !recording) Completions(app, draft, cursor) { text, at ->
            completed = text to at
            cursor = at
            onDraft(text)
        }
        Column {
            Queue(app, chat.queued, online, alone = !box)
            if (box) Surface(
                Modifier.fillMaxWidth(), RoundedCornerShape(18.dp), colours.surfaceContainer,
                border = BorderStroke(1.dp, colours.outline),
            ) {
                Column(Modifier.padding(start = 4.dp, top = 12.dp, end = 8.dp, bottom = 8.dp)) {
                    Files(app, chat.files, copying, Modifier.padding(start = 12.dp, bottom = 8.dp))
                    Typing(
                        draft, onDraft, "Message", Modifier.padding(start = 12.dp).fillMaxWidth().focusRequester(focus),
                        Modifier.heightIn(min = 44.dp), maxLines = 10, onCursor = { cursor = it },
                        caret = { if (it == completed.first) completed.second else it.length },
                    )
                    if (!recording) Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        IconButton({
                            typing = false
                            keyboard?.hide()
                        }) { Icon(painterResource(R.drawable.chevron_down), "Hide the text box", tint = muted) }
                        plus(Modifier)
                        Box(Modifier.weight(1f)) { chat.runs?.let { AgentButton(app, it, online) } }
                        IconButton(listen) { Icon(painterResource(R.drawable.mic), "Dictate", tint = muted) }
                        if (working) stop()
                        val ready = (draft.isNotBlank() || chat.files.isNotEmpty()) && online && !waits && !copying
                        if (working) RoundButton(R.drawable.list_end, "Send when it is done", ready, onClick = onSend)
                        else RoundButton(R.drawable.arrow_up, "Send", ready, onClick = onSend)
                    }
                }
            }
            LaunchedEffect(wanted) {
                if (wanted) focus.requestFocus()
                wanted = false
            }
        }
        if (!box) Files(app, chat.files, copying)
        if (recording) {
            Recording(dictation) { dictation.finish(app.prefs.sendDictation) }
        } else if (!typing) {
            Row(
                Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(Modifier.width(SIDE)) {
                    IconButton({
                        typing = true
                        wanted = true
                    }, Modifier.size(44.dp)) { Icon(painterResource(R.drawable.keyboard), "Type a message", tint = muted) }
                    plus(Modifier.size(44.dp))
                }
                FilledIconButton(listen, Modifier.size(BIG)) {
                    Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(32.dp))
                }
                Box(Modifier.width(SIDE), Alignment.CenterEnd) { if (working) stop() }
            }
        }
    }
}
