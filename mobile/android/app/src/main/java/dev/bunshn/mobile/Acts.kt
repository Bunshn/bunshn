package dev.bunshn.mobile

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.Part
import uniffi.bunshn_mobile_core.Runs
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Context
import uniffi.bunshn_mobile_core.Said

/** A message of the user. Held, it shows what can be done from there on. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun Held(app: App, said: Said?, online: Boolean, message: @Composable () -> Unit) {
    if (said == null) return message()
    var held by remember { mutableStateOf(false) }
    var asking by remember { mutableStateOf(false) }
    Box(
        Modifier.combinedClickable(
            null, null, onLongClickLabel = "More", onLongClick = { held = true }, onClick = {},
        ),
    ) {
        message()
        if (held) HoldMenu(online, { held = false }) { item ->
            if (said.edit) item(R.drawable.pencil, "Edit from here") { asking = true }
            item(R.drawable.git_fork, "Fork from here") { if (!app.held()) app.core.forkFrom(said.nth) }
        }
    }
    if (asking) AlertDialog(
        { asking = false },
        title = { Text("Rewind workspace to before this turn?") },
        text = { Text("Files changed in this and later turns are restored. The conversation continues.") },
        confirmButton = {
            val red = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)
            TextButton({
                asking = false
                app.core.editFrom(said.nth)
            }, enabled = online, colors = red) { Text("Rewind") }
        },
        dismissButton = { TextButton({ asking = false }) { Text("Cancel") } },
    )
}

/** Under a turn that failed: its message once more, as it was or changed. */
@Composable
fun Again(app: App, online: Boolean) = Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
    for ((icon, text, edit) in listOf(
        Triple(R.drawable.rotate_ccw, "Retry", false), Triple(R.drawable.pencil, "Edit and resend", true),
    )) TextButton(
        { app.core.retry(edit) }, Modifier.height(BUTTON), online, BOX,
        contentPadding = PaddingValues(horizontal = 8.dp),
    ) {
        Icon(painterResource(icon), null, Modifier.padding(end = 6.dp).size(15.dp))
        Text(text)
    }
}

/** At the end of a turn that failed: why, in plain words, and the ways on. */
@Composable
fun Failed(app: App, item: Item.Again, online: Boolean) {
    var details by rememberSaveable(item.said) { mutableStateOf(false) }
    val colours = MaterialTheme.colorScheme
    Surface(shape = RoundedCornerShape(12.dp), color = colours.surfaceContainer, border = BorderStroke(1.dp, colours.outline)) {
        Column(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(item.why)
            if (details) Text(item.said, color = colours.onSurfaceVariant)
            Row(Modifier.align(Alignment.End), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton({ details = !details }) { Text(if (details) "Hide details" else "Details") }
                OutlinedButton({ app.core.tryAgain() }, enabled = online) { Text("Try again") }
            }
        }
    }
}

/** Above the message box, which keeps what is typed. */
@Composable
fun SignedOut(app: App, name: String, command: String, runs: Runs?, online: Boolean) {
    var others by rememberSaveable { mutableStateOf(false) }
    val clipboard = LocalClipboardManager.current
    val colours = MaterialTheme.colorScheme
    Surface(
        Modifier.fillMaxWidth().padding(bottom = 6.dp), RoundedCornerShape(12.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, colours.outline),
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
            Text("$name is signed out.")
            Row(Modifier.align(Alignment.End), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (runs != null) TextButton({ others = true }, enabled = online) { Text("Use another agent") }
                OutlinedButton({ clipboard.setText(AnnotatedString(command)) }) { Text("Copy sign-in command") }
            }
        }
    }
    if (others && runs != null) {
        LaunchedEffect(Unit) { app.core.askPicks(Part.HARNESS) }
        Sheet({ others = false }) { Agent(app, runs) }
    }
}

@Composable
private fun Context.colour() = when {
    percent > 85u -> MaterialTheme.colorScheme.error
    percent > 60u -> MaterialTheme.colorScheme.tertiary
    // Not the brand's red, which would read as a warning.
    else -> MaterialTheme.colorScheme.onSurfaceVariant
}

/** How full the model's context is, in a line of small text. */
@Composable
fun Fullness(context: Context, style: TextStyle) = Row(
    Modifier.clearAndSetSemantics { contentDescription = "Context ${context.percent}% full" },
    Arrangement.spacedBy(5.dp), Alignment.CenterVertically,
) {
    CircularProgressIndicator(
        { context.percent.toInt() / 100f }, Modifier.size(12.dp), context.colour(), 2.dp,
        MaterialTheme.colorScheme.outlineVariant, gapSize = 0.dp,
    )
    Text("${context.percent}%", color = MaterialTheme.colorScheme.onSurfaceVariant, style = style, maxLines = 1)
}

/** About the open thread: what it used, the places that belong to it, and the threads that can come
 * from it. */
@Composable
fun ThreadSheet(
    app: App, chat: Chat, online: Boolean, version: Int, onChanges: () -> Unit, onCommands: () -> Unit, onPad: () -> Unit, onWork: () -> Unit, onFind: () -> Unit,
    onEvents: () -> Unit,
    onClose: () -> Unit,
) = Sheet(onClose) { close ->
    val colours = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.bodyMedium
    Text(
        chat.title, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis,
    )
    Column(Modifier.padding(vertical = 14.dp), Arrangement.spacedBy(10.dp)) {
        val line = @Composable { name: String, what: String ->
            Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween) {
                Text(name, color = colours.onSurfaceVariant, style = small)
                Text(what, style = small)
            }
        }
        val used = chat.used
        if (used == null) Text("Nothing used yet", color = colours.onSurfaceVariant, style = small)
        used?.context?.let {
            line("Context", it.words)
            LinearProgressIndicator(
                { it.percent.toInt() / 100f }, Modifier.fillMaxWidth().height(4.dp), it.colour(),
                colours.outlineVariant, gapSize = 0.dp, drawStopIndicator = {},
            )
        }
        used?.let {
            val turns = if (it.turns == 1u) "1 turn" else "${it.turns} turns"
            if (it.cost.isNotEmpty()) line("Cost", "${it.cost} · $turns")
            line("Tokens", "${it.input} in · ${it.output} out" + if (it.cost.isEmpty()) " · $turns" else "")
        }
        // What the computer worked out over the whole thread, sub-threads included.
        val totals = remember(version) { app.core.observation(chat.threadId) }?.totals.orEmpty()
        for (t in totals.filter { it.label in listOf("Worked", "Waited for you", "Tool calls", "Failed") }) {
            line(t.label, t.value)
        }
    }
    HorizontalDivider(color = colours.outlineVariant)
    LaunchedEffect(online) { app.core.readFigures(chat.threadId) }
    SheetLine(R.drawable.list_tree, "Events", online, opens = true) {
        onEvents()
        close()
    }
    // In a repository there is more than what the turns did.
    if (chat.changes > 0u || chat.branch.isNotEmpty()) {
        SheetLine(R.drawable.file_diff, "Changes", opens = true) {
            onChanges()
            close()
        }
    }
    val work = remember(version) { app.core.work(0u) }
    val widgets = remember(version) { app.core.widgets() }
    val shown = widgets.count { !it.hidden }
    val has = listOf(work.headline, if (shown == 1) "1 widget" else if (shown > 1) "$shown widgets" else "")
    if (work.rows.isNotEmpty() || widgets.isNotEmpty()) SheetLine(
        R.drawable.split, "Work", opens = true, note = has.filter { it.isNotEmpty() }.joinToString(" · "),
    ) {
        onWork()
        close()
    }
    LaunchedEffect(online) { app.core.readCommands(chat.threadId) }
    val running = remember(version) { app.core.commands(chat.threadId).running }
    SheetLine(R.drawable.terminal, "Commands", opens = true, note = if (running > 0u) "$running running" else "") {
        onCommands()
        close()
    }
    SheetLine(R.drawable.sticky_note, "Scratchpad", opens = true) {
        onPad()
        close()
    }
    SheetLine(R.drawable.search, "Find in this chat", online, opens = true) {
        if (!app.held()) onFind()
        close()
    }
    HorizontalDivider(color = colours.outlineVariant)
    val act = @Composable { icon: Int, text: String, go: () -> Unit ->
        SheetLine(icon, text, online) {
            if (!app.held()) go()
            close()
        }
    }
    act(R.drawable.list_tree, "New sub-thread") { app.core.subThread(chat.threadId) }
    act(R.drawable.git_fork, "Fork thread") { app.core.fork(chat.threadId) }
}

/** Something to do from a sheet; `opens` a place of its own, about which `note` says something. */
@Composable
fun SheetLine(
    icon: Int, text: String, enabled: Boolean = true, opens: Boolean = false, note: String = "", onClick: () -> Unit,
) = Row(
    Modifier.fillMaxWidth().clickable(enabled, role = Role.Button, onClick = onClick).heightIn(min = 46.dp)
        .alpha(if (enabled) 1f else .38f),
    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
) {
    Icon(painterResource(icon), null, Modifier.size(20.dp))
    Text(text, Modifier.weight(1f))
    if (note.isNotEmpty()) Text(note, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
    if (opens) Icon(
        painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant,
    )
}
