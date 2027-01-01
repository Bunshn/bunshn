package dev.bunshn.mobile

import android.Manifest
import android.app.Activity
import android.view.WindowManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Checkbox
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.PadBlock
import uniffi.bunshn_mobile_core.PadIs
import uniffi.bunshn_mobile_core.PadTab
import uniffi.bunshn_mobile_core.Scratchpad
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.followCursor

/** No page, or no command, in particular. */
const val ANY = -1L

/** The pages that the user and the agents of a thread write together, at the one `start` first. */
@Composable
fun ScratchpadScreen(app: App, chat: Chat, start: Long, online: Boolean, version: Int, onClose: () -> Unit) {
    val id = chat.threadId
    val core = app.core
    val activity = LocalContext.current as Activity
    val pad = remember(version) { core.scratchpad(id) }
    LaunchedEffect(Unit) { core.readScratchpad(id) }
    var pick by rememberSaveable { mutableStateOf(start) }
    var editing by rememberSaveable { mutableStateOf(false) }
    // What is typed for the agent, while that has its field.
    var draft by rememberSaveable { mutableStateOf<String?>(null) }
    val here = pad.pages.find { it.id == pick } ?: pad.pages.firstOrNull()
    val said by rememberUpdatedState(draft to here?.id)
    // What was not sent is not lost: it goes on in the message box.
    DisposableEffect(Unit) {
        onDispose {
            val (words, page) = said
            if (!activity.isChangingConfigurations && words != null && page != null) core.sayAboutPage(id, page, words, false)
        }
    }
    val leave = { if (!app.held()) onClose() }
    Dialog({ if (editing) editing = false else leave() }, DialogProperties(usePlatformDefaultWidth = false)) {
        val colours = MaterialTheme.colorScheme
        val scope = rememberCoroutineScope()
        var error by remember { mutableStateOf("") }
        val act = { what: suspend () -> Unit ->
            error = ""
            scope.launch {
                try {
                    what()
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    error = why(e)
                }
            }
        }
        // The keyboard makes it less high, and does not push its top off the screen.
        val window = (LocalView.current.parent as? DialogWindowProvider)?.window
        @Suppress("DEPRECATION")
        LaunchedEffect(window) { window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE) }
        // Without the computer pages are only read.
        val listening = app.dictation.listening
        val writing = editing && online && here != null && !listening
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.systemBarsPadding().imePadding()) {
                Row(Modifier.padding(end = 4.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton({ if (editing) editing = false else leave() }) { Icon(painterResource(R.drawable.arrow_left), "Back") }
                    Column(Modifier.weight(1f)) {
                        Text("Scratchpad", fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold)
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                painterResource(R.drawable.folder), null, Modifier.padding(end = 5.dp).size(13.dp),
                                tint = colours.onSurfaceVariant,
                            )
                            Text(
                                pad.title, color = colours.onSurfaceVariant, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    if (here != null && online && !listening) {
                        IconButton({ editing = !editing }) {
                            Icon(
                                painterResource(if (editing) R.drawable.check else R.drawable.pencil), if (editing) "Done" else "Edit",
                                tint = if (editing) colours.primary else colours.onSurfaceVariant,
                            )
                        }
                        More(here, { core.renameScratch(id, here.id, it) }) { act { core.deleteScratch(id, here.id) } }
                    }
                }
                if (pad.known) Tabs(pad, here, online, news(app.prefs), { pick = it }) {
                    act {
                        pick = core.addScratch(id)
                        editing = true
                    }
                }
                val wrong = error.ifEmpty { pad.error }
                if (wrong.isNotEmpty()) Box(Modifier.padding(14.dp, 6.dp)) { ErrorNote(wrong) }
                if (!online) Box(Modifier.padding(14.dp, 6.dp)) {
                    val saved = pad.savedAt?.let { "Saved on this phone ${clock(LocalContext.current, it)}. To read only." }
                    Note(R.drawable.cloud_off, "${app.computerName()} is away", under = saved ?: "")
                }
                if (pad.known && start != ANY && pick == start && pad.pages.none { it.id == start }) {
                    Box(Modifier.padding(14.dp, 6.dp)) { Note(R.drawable.sticky_note, "That page was deleted") }
                }
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    if (here == null) Box(Modifier.fillMaxSize().padding(28.dp), Alignment.Center) {
                        if (!pad.known && !pad.missing) Spinner(24.dp)
                        else Text(
                            if (pad.missing) "These pages are not saved on this phone. They open when ${app.computerName()} is back."
                            else "No pages. A plan, notes or a drawing that you and ${pad.agent} work on together go here.",
                            color = colours.onSurfaceVariant, textAlign = TextAlign.Center,
                        )
                    } else key(here.id) {
                        if (writing) PageText(app, id, here) else Page(app, id, here, online, version)
                    }
                }
                // A recording can always be ended, whatever became of the page or the computer.
                if (here != null && (listening || online && !writing)) Speak(app, chat, pad, here, draft) { draft = it }
                else if (listening) Box(Modifier.padding(14.dp, 8.dp)) { Recording(app.dictation) { app.dictation.finish(false) } }
            }
        }
    }
}

@Composable
private fun Tabs(pad: Scratchpad, here: PadTab?, online: Boolean, news: Color, onPick: (Long) -> Unit, onAdd: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 14.dp, vertical = 8.dp),
        Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
    ) {
        for (its in pad.pages) key(its.id) {
            val on = its.id == here?.id
            val view = remember { BringIntoViewRequester() }
            LaunchedEffect(on, its.title) { if (on) view.bringIntoView() }
            PickChip(on, { onPick(its.id) }) {
                if (its.news && !on) Box(
                    Modifier.padding(end = 7.dp).size(7.dp).background(news, CircleShape)
                        .semantics { contentDescription = "Changed" },
                )
                Text(
                    its.title, Modifier.bringIntoViewRequester(view).widthIn(max = 200.dp), fontSize = 14.5.sp, maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (online) IconButton(onAdd, Modifier.size(40.dp)) {
            Icon(painterResource(R.drawable.plus), "Add a page", Modifier.size(20.dp), tint = colours.onSurfaceVariant)
        }
    }
}

/** What else can be done with a page. */
@Composable
private fun More(here: PadTab, onRename: (String) -> Unit, onDelete: () -> Unit) = Box {
    var open by remember { mutableStateOf(false) }
    var rename by remember { mutableStateOf(false) }
    var delete by remember { mutableStateOf(false) }
    IconButton({ open = true }) {
        Icon(painterResource(R.drawable.ellipsis_vertical), "More", tint = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    if (open) HoldMenu(true, { open = false }) { item ->
        item(R.drawable.pencil, "Rename") { rename = true }
        item(R.drawable.trash, "Delete") { delete = true }
    }
    if (rename) Rename(here.title, { rename = false }, onRename = onRename)
    if (delete) AlertDialog(
        { delete = false },
        title = { Text("Delete “${here.title}”?") },
        text = { Text("It is gone on all your devices and for the agent. This cannot be undone.") },
        confirmButton = {
            TextButton({
                delete = false
                onDelete()
            }) { Text("Delete", color = MaterialTheme.colorScheme.error) }
        },
        dismissButton = { TextButton({ delete = false }) { Text("Cancel") } },
    )
}

/** The colour of what an agent wrote since, or points at. */
@Composable
fun news(prefs: Prefs) = paint(prefs.palette, prefs.isDark())("info")

/** How long what an agent wrote stays marked. */
private const val FRESH = 20_000L

/** A page to read, and to tick its tasks. */
@Composable
private fun Page(app: App, id: String, here: PadTab, online: Boolean, version: Int) {
    val life = LocalLifecycleOwner.current
    LaunchedEffect(here.news, here.version) {
        if (here.news) life.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            delay(FRESH)
            app.core.scratchSeen(id, here.id)
        }
    }
    DisposableEffect(Unit) { onDispose { app.core.scratchSeen(id, here.id) } }
    val blocks by produceState<List<PadBlock>?>(null, here.version) {
        value = withContext(Dispatchers.Default) { app.core.scratchPage(id, here.id) }
    }
    val shown = blocks ?: return
    if (shown.isEmpty()) return Box(Modifier.fillMaxSize().padding(28.dp), Alignment.Center) {
        Text("This page is empty.", color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    Blocks(app, shown, version, online) { app.core.tick(id, here.id, it.at, it.line) }
}

/** Markdown in its parts. Without `onTick` its tasks are only to be read. */
@Composable
fun Blocks(app: App, blocks: List<PadBlock>, version: Int, online: Boolean, onTick: ((PadIs.Task) -> Unit)?) {
    val mark = news(app.prefs).copy(alpha = .16f)
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(14.dp, 6.dp, 14.dp, 24.dp)) {
        items(blocks) { block ->
            val fresh = if (block.fresh) Modifier.background(mark, RoundedCornerShape(6.dp)) else Modifier
            Box(Modifier.padding(start = (block.depth.toInt() * 14).dp)) {
                when (val its = block.`is`) {
                    is PadIs.Task -> Row(
                        Modifier.fillMaxWidth()
                            .toggleable(its.done, online && onTick != null, Role.Checkbox) { onTick?.invoke(its) }
                            .heightIn(min = 44.dp).padding(vertical = 4.dp),
                        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
                    ) {
                        Checkbox(its.done, null, enabled = online && onTick != null)
                        Box(fresh.padding(horizontal = 3.dp).alpha(if (its.done) .65f else 1f)) { Reply(its.text, app.prefs) }
                    }

                    is PadIs.Text -> Column(fresh.fillMaxWidth().padding(vertical = 6.dp), Arrangement.spacedBy(8.dp)) {
                        if (its.text.isNotBlank()) Reply(its.text, app.prefs)
                        Attached(app, its.images, its.files)
                    }

                    is PadIs.Diagram -> Box(fresh.padding(vertical = 8.dp)) {
                        LaunchedEffect(its.src, app.prefs.palette, app.prefs.isDark()) { app.core.draw(its.src) }
                        Drawing(app, its.src, version)
                    }

                    is PadIs.Html -> Box(fresh.padding(vertical = 8.dp)) {
                        val context = LocalContext.current
                        Offer("HTML page", "Open") { openPage(context, its.src) }
                    }
                }
            }
        }
    }
}

/** Where the cursor is in which text. */
private class Cursor(var text: String, var at: Int)

/** The text of a page, to be written on. It is saved by itself. */
@Composable
private fun PageText(app: App, id: String, here: PadTab) {
    var text by remember(here.refilled) { mutableStateOf(app.core.scratchText(id, here.id)) }
    val cursor = remember { Cursor(text, 0) }
    // Someone else wrote on it: the cursor stays at its word.
    if (cursor.text != text) {
        cursor.at = followCursor(cursor.text, text, cursor.at.toUInt()).toInt()
        cursor.text = text
    }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    Typing(
        text, {
            cursor.text = it
            text = it
            app.core.scratchTyped(id, here.id, it)
        }, "# Title", Modifier.fillMaxSize().padding(horizontal = 14.dp, vertical = 6.dp).focusRequester(focus),
        Modifier.fillMaxSize(), 15.sp, onCursor = { cursor.at = it }, caret = { cursor.at },
    )
}

/** Speak or write to the agent about the page. `draft` is what is typed for it, null without a field. */
@Composable
private fun Speak(app: App, chat: Chat, pad: Scratchpad, here: PadTab, draft: String?, onDraft: (String?) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val dictation = app.dictation
    val muted = colours.onSurfaceVariant
    LocalView.current.keepScreenOn = dictation.listening
    if (!pad.writes && !dictation.listening) return Text(
        "The agent of a side chat only reads these pages.", Modifier.fillMaxWidth().padding(14.dp), muted,
        style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center,
    )
    var sent by remember { mutableStateOf(false) }
    LaunchedEffect(sent) {
        if (sent) delay(4000)
        sent = false
    }
    val say = { page: Long, words: String ->
        app.core.sayAboutPage(chat.threadId, page, words, true)
        sent = true
    }
    // Words may come after this is closed.
    var up by remember { mutableStateOf(true) }
    DisposableEffect(Unit) { onDispose { up = false } }
    val typed by rememberUpdatedState(draft)
    val listen = {
        val page = here.id
        dictation.start { words ->
            when {
                words.isBlank() -> {}
                app.prefs.sendDictation -> say(page, words)
                up -> onDraft(listOfNotNull(typed?.trim()?.ifEmpty { null }, words).joinToString(" "))
                else -> app.core.sayAboutPage(chat.threadId, page, words, false)
            }
        }
    }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { if (it) listen() }
    Column(Modifier.padding(horizontal = 14.dp, vertical = 8.dp), Arrangement.spacedBy(8.dp)) {
        ErrorNote(dictation.error)
        WritingDown(dictation, chat.hold)
        if (dictation.listening) return@Column Recording(dictation) { dictation.finish(false) }
        if (!dictation.writing) Row(
            Modifier.align(Alignment.CenterHorizontally).heightIn(min = 24.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
        ) {
            if (chat.status == Status.WORKING) Spinner()
            val hint = when {
                chat.status == Status.WORKING -> "${pad.agent} is working"
                sent -> "Sent to ${pad.agent}"
                chat.status == Status.NEEDS_YOU -> "${pad.agent} needs you: go back to the chat"
                else -> "Say what to change on this page"
            }
            Text(hint, color = muted, style = MaterialTheme.typography.bodyMedium)
        }
        if (draft != null) {
            val focus = remember { FocusRequester() }
            LaunchedEffect(Unit) { focus.requestFocus() }
            Surface(
                Modifier.fillMaxWidth(), RoundedCornerShape(18.dp), colours.surfaceContainer, border = BorderStroke(1.dp, colours.outline),
            ) {
                Row(Modifier.padding(start = 14.dp, end = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Typing(
                        draft, onDraft, "What to change", Modifier.weight(1f).padding(vertical = 12.dp).focusRequester(focus),
                        Modifier, maxLines = 6,
                    )
                    if (draft.isBlank()) IconButton({ onDraft(null) }) {
                        Icon(painterResource(R.drawable.chevron_down), "Hide the text box", tint = muted)
                    } else FilledIconButton({
                        say(here.id, draft)
                        onDraft(null)
                    }) { Icon(painterResource(R.drawable.arrow_up), "Send", Modifier.size(20.dp)) }
                }
            }
        } else Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween, Alignment.CenterVertically) {
            IconButton({ onDraft("") }, Modifier.size(44.dp)) {
                Icon(painterResource(R.drawable.keyboard), "Type what to change", tint = muted)
            }
            FilledIconButton({ mic.launch(Manifest.permission.RECORD_AUDIO) }, Modifier.size(72.dp)) {
                Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(32.dp))
            }
            Spacer(Modifier.size(44.dp))
        }
    }
}
