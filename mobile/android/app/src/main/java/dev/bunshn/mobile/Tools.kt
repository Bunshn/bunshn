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
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.About
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.DiffKind
import uniffi.bunshn_mobile_core.DiffRow
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Remark

/** What stands beside a chat, one at a time. */
enum class Tool(val title: String, val icon: Int) {
    CHANGES("Changes", R.drawable.file_diff),
    THREADS("Sub-threads", R.drawable.split),
    SESSION("Session", R.drawable.gauge),
    TERMINAL("Commands", R.drawable.terminal),
    SCRATCHPAD("Scratchpad", R.drawable.sticky_note),
    EVENTS("Events", R.drawable.list_tree),
    AUTOMATIONS("Automations", R.drawable.clock),
}

/** What covers the bottom of a tool: the keyboard, or the phone's own bar. */
val AtBottom @Composable get() = WindowInsets.ime.union(WindowInsets.navigationBars)

/** The top of a tool: its name, which opens the sheet with all of them, a line under that, and what the tool has
 * for itself. */
typealias ToolBar = @Composable (under: String, actions: @Composable RowScope.() -> Unit) -> Unit

@Composable
fun ToolsPage(app: App, chat: Chat, link: Link, version: Int, desk: Desk) {
    val online = link == Link.Online
    // Without one that was opened: what the agent did, or how it is.
    val tool = desk.tool ?: if (chat.changes > 0u) Tool.CHANGES else Tool.SESSION
    var sheet by remember { mutableStateOf(false) }
    val back = { app.turnTo(CHAT) }
    Back(onBack = back)
    if (sheet) ToolSheet(app, chat, online, version, tool, desk) { sheet = false }
    val bar: ToolBar = { under, actions ->
        Row(Modifier.fillMaxWidth().statusBarsPadding().padding(end = 4.dp).heightIn(min = 64.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(back) { Icon(painterResource(R.drawable.arrow_left), "Back to the chat") }
            Column(Modifier.weight(1f).clickable(onClickLabel = "All tools", role = Role.Button) { sheet = true }.padding(vertical = 6.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(tool.title, fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold)
                    Icon(painterResource(R.drawable.chevron_down), null, Modifier.size(16.dp))
                }
                Text(
                    under.ifEmpty { chat.title }, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
            actions()
        }
    }
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        key(chat.key, tool, desk.start) {
            when (tool) {
                Tool.CHANGES -> ChangesTool(app, chat, desk, online, version, bar, back)
                Tool.THREADS -> Spoken(app, chat, bar, "the sub-threads") { SubThreads(app, desk, version, online) }
                Tool.SESSION -> Spoken(app, chat, bar, "the cards beside the chat") { Session(app, chat, desk, version, online) }
                Tool.TERMINAL -> Commands(app, chat, desk.of.ifEmpty { chat.threadId }, desk.command, online, version, bar)
                Tool.SCRATCHPAD -> ScratchpadTool(app, chat, desk.page, online, version, bar)
                Tool.EVENTS -> Spoken(app, chat, bar, "the events") { Events(app, chat.threadId, version, online) }
                Tool.AUTOMATIONS -> AutomationsScreen(app, link, version, bar, back)
            }
        }
    }
}

/** All tools, to open one. */
@Composable
fun ToolSheet(app: App, chat: Chat, online: Boolean, version: Int, on: Tool?, desk: Desk, onClose: () -> Unit) = Sheet(onClose) { close ->
    // Not while the output of another thread's command is on the screen.
    LaunchedEffect(online) { if (on != Tool.TERMINAL || desk.of.isEmpty()) app.core.readCommands(chat.threadId) }
    val work = remember(version) { app.core.work(0u) }
    val cards = remember(version) { app.core.widgets().count { !it.hidden } }
    val running = remember(version) { app.core.commands(chat.threadId).running }
    Text("Tools", Modifier.padding(bottom = 8.dp), fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
    Column(Modifier.verticalScroll(rememberScrollState())) {
        for (tool in Tool.entries) {
            val note = when (tool) {
                Tool.THREADS -> work.headline
                Tool.SESSION -> if (cards == 1) "1 card" else if (cards > 1) "$cards cards" else ""
                Tool.TERMINAL -> if (running > 0u) "$running running" else ""
                else -> ""
            }
            SheetLine(tool.icon, tool.title, opens = tool != on, note = note) {
                if (app.tied()) return@SheetLine
                if (tool != on) desk.open(tool)
                app.turnTo(TOOLS)
                close()
            }
        }
    }
}

/** A tool with a mic under it, for what is said about it. */
@Composable
private fun Spoken(app: App, chat: Chat, bar: ToolBar, what: String, content: @Composable () -> Unit) = Column {
    bar("") {}
    Box(Modifier.weight(1f).padding(horizontal = 16.dp)) { content() }
    SpeakBar(app, chat, About.Thing(what), "Say something about this")
}

@Composable
private fun ChangesTool(app: App, chat: Chat, desk: Desk, online: Boolean, version: Int, bar: ToolBar, onChat: () -> Unit) = Column {
    var line by remember { mutableStateOf<About.Line?>(null) }
    // It stays marked while it is spoken about.
    val listening = app.dictation.listening
    var spoken by remember { mutableStateOf(false) }
    LaunchedEffect(listening) {
        if (listening) return@LaunchedEffect
        if (spoken) line = null
        spoken = false
    }
    bar(if (desk.turn.isEmpty()) "" else desk.title) {}
    Box(Modifier.weight(1f)) {
        Changes(app, chat, desk.turn, desk.file, online, version, Marks(line) { if (!listening) line = if (line == it) null else it }, onChat)
    }
    val about = line ?: About.Thing(if (desk.turn.isEmpty()) "the changes" else "the changes of “${desk.title}”")
    SpeakBar(app, chat, about, line?.let { "For ${it.place()}" } ?: "Tap a line to comment on it") { spoken = true }
}

/** The line that is spoken about, and a tap on one. */
class Marks(val on: About.Line?, val tap: (About.Line) -> Unit)

/** The line `row` of the file at `path`, to speak about. */
fun DiffRow.about(path: String): About.Line? {
    val mark = when (kind) {
        DiffKind.ADD -> "+"
        DiffKind.DEL -> "-"
        DiffKind.SAME -> " "
        DiffKind.GAP -> return null
    }
    return number?.let { About.Line(path, it, kind == DiffKind.DEL, mark + text) }
}

fun About.Line.place() = "${path.substringAfterLast('/')}:$number"

/** Under a tool: the mic, for `about`, and the comments that were made so far. `onStart`: the mic is on. */
@Composable
fun SpeakBar(app: App, chat: Chat, about: About, hint: String, onStart: () -> Unit = {}) {
    val dictation = app.dictation
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    LocalView.current.keepScreenOn = dictation.listening
    val mic = rememberLauncherForActivityResult(RequestPermission()) { ok ->
        if (ok) {
            val thread = chat.threadId
            val into = if (about is About.Line) about.place() else "“${chat.title}”"
            dictation.start("For $into", said = { pcm, mode, send ->
                app.core.dictateAbout(thread, about, pcm, mode, app.prefs.polishCustom, send)
            })
            if (dictation.listening) onStart()
        }
    }
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    Column(
        Modifier.windowInsetsPadding(AtBottom).padding(horizontal = 14.dp, vertical = 8.dp),
        Arrangement.spacedBy(6.dp),
    ) {
        ReadingBar(app)
        ErrorNote(dictation.error.ifEmpty { app.reader.error })
        WritingDown(dictation, chat.hold)
        if (chat.waits.isEmpty()) Remarks(app, chat.remarks, (app.core.link() == Link.Online || chat.sendsOffline) && !app.copying.containsValue(chat.key))
        if (dictation.listening) Recording(dictation) { dictation.done() }
        else Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
            Text(hint, Modifier.weight(1f), muted, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            FilledIconButton({ mic.launch(Manifest.permission.RECORD_AUDIO) }, Modifier.size(56.dp)) {
                Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(26.dp))
            }
        }
    }
}

/** The comments that go with the next message, and a button that sends them as they are. */
@Composable
fun Remarks(app: App, all: List<Remark>, sends: Boolean, onSend: () -> Unit = { app.core.send() }) {
    if (all.isEmpty()) return
    val colours = MaterialTheme.colorScheme
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), colours.surfaceContainer, border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column(Modifier.padding(start = 14.dp)) {
            Column(Modifier.heightIn(max = 150.dp).verticalScroll(rememberScrollState())) {
                all.forEachIndexed { at, its ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                            Text(its.place, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.StartEllipsis)
                            Text(its.text.ifEmpty { its.code.joinToString(" ") }, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        }
                        IconButton({ app.core.dropRemark(at.toUInt()) }, Modifier.size(44.dp)) {
                            Icon(painterResource(R.drawable.x), "Remove this comment", Modifier.size(16.dp), tint = colours.onSurfaceVariant)
                        }
                    }
                }
            }
            TextButton(onSend, Modifier.align(Alignment.End).padding(end = 6.dp), sends) {
                Text(if (all.size == 1) "Send the comment" else "Send ${all.size} comments")
            }
        }
    }
}
