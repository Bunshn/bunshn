package dev.bunshn.mobile

import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Draft
import uniffi.bunshn_mobile_core.MemoInfo
import uniffi.bunshn_mobile_core.NoteInfo
import uniffi.bunshn_mobile_core.NoteList

private val ROW = 14.dp

/** What was asked of the computer, and why it did not do it. */
internal suspend fun tried(ask: suspend () -> Unit): String = try {
    ask()
    ""
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    why(e)
}

/** The notes of a project, or about the user. It opens at the project `at` and its note `note`,
 * which can also be one about the user. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MemoryScreen(
    app: App, version: Int, onBack: () -> Unit, at: String? = null, note: Long? = null, onThread: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val online = remember(version) { app.core.link() } == uniffi.bunshn_mobile_core.Link.Online
    val projects = remember(version) { app.core.noteProjects() }
    var picked by rememberSaveable { mutableStateOf(at ?: projects.firstOrNull()?.id) }
    var you by rememberSaveable { mutableStateOf(false) }
    val project = projects.find { it.id == picked } ?: projects.firstOrNull()
    val of = if (you) null else project?.id
    val news = remember(version) { app.core.notesVersion() }
    var again by remember { mutableIntStateOf(0) }
    var list by remember(of) { mutableStateOf<NoteList?>(null) }
    var error by remember(of) { mutableStateOf("") }
    LaunchedEffect(of, news, again, online) {
        if (online) tried { list = app.core.noteList(of) }.let { if (it.isNotEmpty()) error = it }
    }
    val act = { ask: suspend () -> Unit ->
        scope.launch {
            error = tried(ask)
            again++
        }
        Unit
    }
    var open by rememberSaveable { mutableStateOf(note) }
    var fresh by rememberSaveable { mutableStateOf(false) }
    var pick by remember { mutableStateOf(false) }
    val its = list?.run { check + start + search + deleted }?.find { it.id == open }
    // Not among the project's: then it is one about the user.
    LaunchedEffect(list) {
        if (list != null && note != null && open == note && its == null) you = true
    }
    if (its != null || fresh) {
        val close = {
            open = null
            fresh = false
        }
        val draft = its?.draft ?: Draft(null, of, "", "", emptyList(), 0u)
        return NotePage(app, draft, its, online, close, { again++ }, onThread)
    }
    BackHandler(onBack = onBack)
    Scaffold(
        topBar = {
            TopAppBar(
                { Text("Memory", style = MaterialTheme.typography.titleMedium) },
                navigationIcon = { IconButton(onBack) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
                actions = {
                    ComputerPicker(app, version)
                    IconButton({ fresh = true }, enabled = online && list != null) {
                        Icon(painterResource(R.drawable.plus), "New note")
                    }
                },
            )
        },
    ) { inner ->
        LazyColumn(
            Modifier.padding(inner).fillMaxSize(),
            contentPadding = PaddingValues(start = 18.dp, end = 18.dp, bottom = 24.dp),
        ) {
            item("tabs") {
                Row(Modifier.padding(bottom = 12.dp), Arrangement.spacedBy(8.dp)) {
                    if (project != null) PickChip(!you, { if (!you && projects.size > 1) pick = true else you = false }) {
                        Text(project.name, Modifier.weight(1f, false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (projects.size > 1) Icon(
                            painterResource(R.drawable.chevron_down), "Another project",
                            Modifier.padding(start = 6.dp).size(14.dp),
                        )
                    }
                    PickChip(you || project == null, { you = true }) { Text("About you") }
                }
                if (error.isNotEmpty()) ErrorNote(error)
                if (!online) Note(R.drawable.cloud_off, "${app.computerName()} is away")
            }
            val all = list ?: return@LazyColumn
            if (of != null && project != null) item("switch") {
                Bordered(first = true, last = true) {
                    Row(
                        Modifier.fillMaxWidth().toggleable(all.projectOn, online, Role.Switch) { on ->
                            list = all.copy(projectOn = on)
                            act { app.core.setMemory(of, on) }
                        }.padding(horizontal = ROW, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text("Use memory in ${project.name}")
                            Small("Claude\u2019s own memory is off in Bunshn while this is on.")
                            if (!all.on) Small("Memory is off on your computer")
                        }
                        Switch(all.projectOn, null)
                    }
                }
            }
            notes("To check", "${all.check.size}", all.check, true) { open = it }
            notes("Agents start with these", count(all.start.size), all.start) { open = it }
            notes("Found by search only", count(all.search.size), all.search) { open = it }
            notes("Deleted", "kept for 30 days", all.deleted) { open = it }
            if (all.check.isEmpty() && all.start.isEmpty() && all.search.isEmpty() && all.deleted.isEmpty())
                item("none") { Small("No notes yet. What agents keep for later threads shows here.", Modifier.padding(top = 20.dp)) }
        }
    }
    if (pick) Sheet({ pick = false }) { close ->
        for (p in projects) Pickable(p.name, p.id == project?.id) {
            picked = p.id
            close()
        }
    }
}

private fun count(n: Int) = "$n ${if (n == 1) "note" else "notes"}"

@Composable
private fun Small(text: String, modifier: Modifier = Modifier) = Text(
    text, modifier, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp,
)

/** A row of a list with a line around all of it. */
@Composable
private fun Bordered(first: Boolean, last: Boolean, content: @Composable () -> Unit) {
    val round = { on: Boolean -> if (on) 12.dp else 0.dp }
    val shape = RoundedCornerShape(round(first), round(first), round(last), round(last))
    Column(Modifier.clip(shape).border(1.dp, MaterialTheme.colorScheme.outlineVariant, shape)) { content() }
}

private fun LazyListScope.notes(
    name: String, says: String, list: List<NoteInfo>, check: Boolean = false, onOpen: (Long) -> Unit,
) {
    if (list.isEmpty()) return
    item(name) {
        val colours = MaterialTheme.colorScheme
        Row(
            Modifier.fillMaxWidth().padding(top = 20.dp, bottom = 8.dp),
            if (check) Arrangement.spacedBy(8.dp) else Arrangement.SpaceBetween, Alignment.CenterVertically,
        ) {
            Text(name, color = if (check) colours.tertiary else colours.onSurface, fontWeight = FontWeight.Medium, fontSize = 15.sp)
            Small(says)
        }
    }
    itemsIndexed(list, { _, note -> note.id }) { at, note ->
        Bordered(at == 0, at == list.lastIndex) {
            Column(Modifier.fillMaxWidth().clickable { onOpen(note.id) }.padding(horizontal = ROW, vertical = 9.dp)) {
                Text(note.draft.title, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Small(note.line)
            }
        }
    }
}

/** One note, to read and to change; `its` is `null` for one from a card in a chat, and a new one. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun NotePage(
    app: App, draft: Draft, its: NoteInfo?, online: Boolean, onClose: () -> Unit, onDone: () -> Unit,
    onThread: (String) -> Unit = {},
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    // What it was filled with, until the user changes it: then that version is what is saved over.
    var from by remember { mutableStateOf(draft) }
    var title by rememberSaveable { mutableStateOf(draft.title) }
    var text by rememberSaveable { mutableStateOf(draft.text) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    var leaving by remember { mutableStateOf(false) }
    // The earlier version that is open: it is read before it can be brought back.
    var opened by rememberSaveable { mutableStateOf<Long?>(null) }
    val changed = title != from.title || text != from.text
    LaunchedEffect(draft) {
        if (!changed) {
            from = draft
            title = draft.title
            text = draft.text
        }
    }
    Holds(changed)
    if (changed) DisposableEffect(Unit) {
        app.noting = true
        onDispose { app.noting = false }
    }
    val act = { closes: Boolean, ask: suspend () -> Unit ->
        busy = true
        scope.launch {
            error = tried(ask)
            busy = false
            onDone()
            if (error.isEmpty() && closes) onClose()
        }
        Unit
    }
    val save = { act(true) { app.core.saveNote(from.copy(title = title, text = text)) } }
    val leave = { if (changed) leaving = true else onClose() }
    BackHandler(onBack = leave)
    val day = { at: Long -> DateUtils.getRelativeTimeSpanString(at, System.currentTimeMillis(), DateUtils.DAY_IN_MILLIS).toString() }
    Scaffold(topBar = {
        TopAppBar(
            { Text(if (from.id == null) "New note" else "Note", style = MaterialTheme.typography.titleMedium) },
            navigationIcon = { IconButton(leave) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
        )
    }) { inner ->
        Column(
            Modifier.padding(inner).fillMaxSize().imePadding().verticalScroll(rememberScrollState())
                .padding(start = 18.dp, end = 18.dp, bottom = 24.dp),
            Arrangement.spacedBy(10.dp),
        ) {
            if (its != null && (its.card != null || its.missing.isNotEmpty()) && !its.deleted)
                Text(its.line, color = MaterialTheme.colorScheme.tertiary, fontSize = 14.sp)
            if (its?.deleted == true) SelectionContainer {
                Column {
                    Text(title, fontWeight = FontWeight.Medium)
                    Text(text)
                }
            } else {
                Field(title, { title = it }, "Title", Modifier.fillMaxWidth())
                Field(text, { text = it }, "What later agents should know", Modifier.fillMaxWidth())
            }
            its?.now?.let {
                Text("As it is now", fontWeight = FontWeight.Medium)
                Small(its.title)
                Small(it)
                if (its.nowFiles.isNotEmpty()) Small("Files: ${its.nowFiles.joinToString()}")
            }
            if (its != null) {
                Fact("Written by") { Text("${its.by}, ${day(its.changedAt)}") }
                its.threadId?.let { id ->
                    Fact("In") {
                        Text(
                            its.thread, Modifier.clickable { if (!changed) onThread(id) else leaving = true },
                            MaterialTheme.colorScheme.primary, maxLines = 2, overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            }
            if (from.files.isNotEmpty()) Fact("Belongs to") {
                Column { for (f in from.files) Text(if (its?.missing?.contains(f) == true) "$f (gone)" else f) }
            }
            its?.usedAt?.let { Fact("Last used") { Text(day(it)) } }
            if (its != null && its.older.isNotEmpty()) {
                Text("Earlier", Modifier.padding(top = 8.dp), fontWeight = FontWeight.Medium)
                for (o in its.older) {
                    val version = o.version.toLong()
                    val open = opened == version
                    Column(Modifier.fillMaxWidth().clickable { opened = if (open) null else version }.padding(vertical = 6.dp)) {
                        Text(o.title, maxLines = if (open) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
                        Small("${o.by}, ${day(o.at)}")
                    }
                    if (open) {
                        SelectionContainer { Text(o.text) }
                        if (o.files.isNotEmpty()) Small("Files: ${o.files.joinToString()}")
                        if (its.card == null && !its.deleted) Secondary("Restore", online && !busy && !changed) {
                            act(false) { app.core.restoreNote(its.id, o.version) }
                        }
                    }
                }
            }
            ErrorNote(error)
            val can = online && !busy
            FlowRow(
                Modifier.padding(top = 8.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp),
            ) {
                val card = its?.card
                when {
                    its?.deleted == true -> Primary("Restore", can) { act(true) { app.core.restoreNote(its.id, null) } }
                    changed || its == null -> Primary("Save", can && changed, save)
                    card != null -> {
                        Primary(its.yes, can) { act(true) { app.core.keepNote(card, true) } }
                        Secondary(its.no, can) { act(true) { app.core.keepNote(card, false) } }
                    }

                    else -> {
                        if (its.missing.isNotEmpty()) Primary("Keep without the file", can) {
                            act(true) { app.core.saveNote(from.copy(files = from.files - its.missing.toSet())) }
                        }
                        Secondary(if (its.pinned) "Unpin" else "Pin", can) {
                            act(false) { app.core.pinNote(its.id, !its.pinned) }
                        }
                        Secondary("Delete", can) { act(true) { app.core.deleteNote(its.id) } }
                    }
                }
            }
        }
    }
    if (leaving) AlertDialog(
        { leaving = false }, title = { Text("Save your change?") },
        confirmButton = {
            TextButton({
                leaving = false
                save()
            }, enabled = online) { Text("Save") }
        },
        dismissButton = { TextButton(onClose) { Text("Discard") } },
    )
}

@Composable
private fun Fact(name: String, value: @Composable () -> Unit) = Row {
    Text(name, Modifier.width(100.dp), MaterialTheme.colorScheme.onSurfaceVariant)
    value()
}

/** What an agent did with a note, in the chat, and what the user can do about it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun MemoCard(app: App, memo: MemoInfo, online: Boolean) {
    val colours = MaterialTheme.colorScheme
    val scope = rememberCoroutineScope()
    var busy by remember(memo) { mutableStateOf(false) }
    var error by remember(memo) { mutableStateOf("") }
    var edit by rememberSaveable(memo.card) { mutableStateOf(false) }
    val answer = { keep: Boolean ->
        busy = true
        scope.launch {
            error = tried { app.core.keepNote(memo.card, keep) }
            busy = false
        }
        Unit
    }
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, if (memo.waits) colours.tertiary else colours.outlineVariant),
    ) {
        Column(Modifier.padding(14.dp), Arrangement.spacedBy(5.dp)) {
            Text(
                memo.title, color = if (memo.over) colours.onSurfaceVariant else colours.onSurface,
                fontWeight = FontWeight.Medium,
            )
            if (memo.text.isNotEmpty()) Text(memo.text, fontSize = 15.sp)
            if (memo.files.isNotEmpty()) Small("Files: ${memo.files.joinToString()}")
            Small(memo.line)
            val can = online && !busy
            if (!memo.over) FlowRow(
                Modifier.padding(top = 5.dp).heightIn(min = BUTTON), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp),
            ) {
                if (memo.yes.isNotEmpty()) Primary(memo.yes, can) { answer(true) }
                if (memo.edit != null) Secondary("Edit", can) { edit = true }
                TextButton({ answer(false) }, enabled = can) { Text(memo.no) }
            }
            ErrorNote(error)
        }
    }
    val draft = memo.edit
    if (edit && draft != null) Dialog({ edit = false }, DialogProperties(usePlatformDefaultWidth = false, dismissOnBackPress = false)) {
        NotePage(app, draft, null, online, { edit = false }, {})
    }
}
