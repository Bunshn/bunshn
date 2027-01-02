package dev.bunshn.mobile

import androidx.compose.ui.window.DialogProperties
import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.ListItem
import uniffi.bunshn_mobile_core.Status

/** Every thread in one list, as in the desktop's sidebar. */
@Composable
fun ThreadsScreen(
    app: App, link: Link, version: Int, onSearch: () -> Unit, onAutomations: () -> Unit, onToday: () -> Unit, onSettings: () -> Unit,
) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val grouped = app.prefs.group == "projects"
    // Ages go up without news from the computer.
    val minute by produceState(0) {
        while (true) {
            delay(60_000)
            value += 1
        }
    }
    var settled by rememberSaveable { mutableStateOf(false) }
    var archived by rememberSaveable { mutableStateOf(false) }
    val rows = remember(version, minute, grouped, settled, archived) {
        app.core.threads(grouped, settled, archived)
    }
    val list = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val canStart = remember(version) { app.core.canStart() }
    val error = remember(version) { app.core.error() }
    val automations = remember(version) { app.core.hasAutomations() }
    var held by remember { mutableStateOf<ListItem.Thread?>(null) }
    var rename by remember { mutableStateOf<ListItem.Thread?>(null) }
    // With what goes with it.
    var delete by remember { mutableStateOf<Pair<ListItem.Thread, String>?>(null) }
    var settle by remember { mutableStateOf<Pair<ListItem.Thread, Int>?>(null) }
    // The project whose folders are shown.
    var folders by rememberSaveable { mutableStateOf<String?>(null) }
    var adding by rememberSaveable { mutableStateOf(false) }
    val computers = remember(version) { app.core.computers() }
    val others = remember(version) { app.core.othersNeed() }
    val update = remember(version) { app.core.updateNote() }
    var switching by remember { mutableStateOf(false) }
    var menu by remember { mutableStateOf(false) }
    // Ask once the phone is paired: approvals arrive as notifications.
    val notify = rememberLauncherForActivityResult(RequestPermission()) {}
    LaunchedEffect(Unit) {
        if (Build.VERSION.SDK_INT >= 33) notify.launch(Manifest.permission.POST_NOTIFICATIONS)
    }
    // Only a tap here says where shared files go.
    val go = { open: () -> Unit ->
        open()
        app.placeShared()
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.surfaceDim, contentColor = MaterialTheme.colorScheme.onSurface,
        topBar = {
            app.shared?.let {
                Box(Modifier.statusBarsPadding().padding(horizontal = 12.dp, vertical = 8.dp)) {
                    Note(if (it.count > 0) R.drawable.file_text else R.drawable.pencil, "Choose a thread for ${it.what}") {
                        IconButton({ app.drop() }, Modifier.size(32.dp)) {
                            Icon(painterResource(R.drawable.x), "Do not attach", Modifier.size(16.dp), tint = muted)
                        }
                    }
                }
            }
        },
        bottomBar = {
            Column(
                Modifier.navigationBarsPadding().padding(start = 12.dp, end = 20.dp, bottom = 10.dp),
                Arrangement.spacedBy(10.dp),
            ) {
                LinkNote(app, link)
                update?.let { UpdateLine(app, it) }
                app.news.Notice()
                if (link != Link.OldApp) app.update.Notice()
                ErrorNote(error)
                val gone = app.core.automationsGone()
                if (gone.isNotEmpty()) Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(gone, Modifier.weight(1f).padding(start = 8.dp), muted, fontSize = 14.sp, lineHeight = 19.sp)
                    TextButton({ app.core.undoSettle() }) { Text("Undo") }
                    IconButton({ app.core.dismissGone() }, Modifier.size(32.dp)) {
                        Icon(painterResource(R.drawable.x), "Dismiss", Modifier.size(16.dp), tint = muted)
                    }
                }
                Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(Modifier.weight(1f).padding(end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        // In a menu, or there is no room left for the name of the computer.
                        Box {
                            IconButton({ menu = true }) { Icon(painterResource(R.drawable.ellipsis_vertical), "More", tint = muted) }
                            if (menu) HoldMenu(true, { menu = false }) { item ->
                                item(R.drawable.chart, "Today", onToday)
                                item(R.drawable.settings, "Settings", onSettings)
                            }
                        }
                        IconButton(onSearch) { Icon(painterResource(R.drawable.search), "Search", tint = muted) }
                        if (computers.size > 1) {
                            TextButton({ switching = true }, Modifier.weight(1f, fill = false)) {
                                val name = computers.firstOrNull { it.current }?.name ?: ""
                                Column {
                                    Text(name, color = muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    if (others.isNotEmpty()) Row(
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Box(Modifier.size(7.dp).background(MaterialTheme.colorScheme.tertiary, CircleShape))
                                        Text(
                                            others, color = MaterialTheme.colorScheme.tertiary, maxLines = 1,
                                            overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodySmall,
                                        )
                                    }
                                }
                            }
                        }
                    }
                    if (canStart) {
                        Button({ go { app.core.newThread(null) } }, Modifier.height(48.dp), shape = CircleShape) {
                            Icon(painterResource(R.drawable.square_pen), null, Modifier.size(20.dp))
                            Text("New thread", Modifier.padding(start = 8.dp))
                        }
                    }
                }
            }
        },
    ) { inner ->
        LazyColumn(Modifier.padding(inner).fillMaxSize(), list) {
            items(rows) { row ->
                when (row) {
                    is ListItem.Project -> ProjectRow(row, { folders = row.id }) { go { app.core.newThread(row.id) } }
                    is ListItem.Unsent -> Line(0, { go { app.core.openUnsent(row.key) } }) {
                        Title(row.text)
                        Icon(
                            painterResource(R.drawable.pencil), "New, not sent yet", Modifier.size(16.dp), tint = muted,
                        )
                    }

                    is ListItem.Finished -> Line(row.depth.toInt(), {
                        go {
                            app.workOf = row.of
                            app.core.open(row.of)
                        }
                    }) {
                        Text(row.text, Modifier.weight(1f), muted)
                        Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = muted)
                    }

                    ListItem.Settled -> Fold(R.drawable.circle_check, "Settled", settled) {
                        settled = !settled
                        // They come below, where there may be no room left on the screen.
                        if (settled) scope.launch { list.animateScrollToItem(rows.indexOf(row)) }
                    }

                    ListItem.Archived -> Fold(R.drawable.archive, "Archived", archived) {
                        archived = !archived
                        if (archived) scope.launch { list.animateScrollToItem(rows.lastIndex) }
                    }

                    is ListItem.Thread -> Box {
                        val on = held?.id == row.id
                        Line(row.depth.toInt(), { go { app.core.open(row.id) } }, { held = row }, on) { ThreadLine(row) }
                        if (on) Menu(
                            app, row, link == Link.Online, { held = null }, { rename = row }, { delete = row to it },
                            { settle = row to it },
                        )
                    }
                }
            }
            if (automations) item {
                Line(0, onAutomations) {
                    Icon(painterResource(R.drawable.clock), null, Modifier.size(18.dp), tint = muted)
                    Text("Automations", Modifier.weight(1f), muted)
                    Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = muted)
                }
            }
        }
        if (rows.isEmpty() && link == Link.Connecting) {
            Box(Modifier.padding(inner).fillMaxSize(), Alignment.Center) { Spinner(24.dp) }
        }
        if (rows.isEmpty() && link == Link.Online) {
            Box(Modifier.padding(inner).fillMaxSize(), Alignment.Center) { Primary("Add project", true) { adding = true } }
        }
    }
    if (switching) Sheet({ switching = false }) { close ->
        for (its in computers) Pickable(its.name, its.current, its.hint()) {
            app.switchTo(its.id)
            close()
        }
        AddComputer {
            app.addComputer()
            close()
        }
    }
    folders?.let { ProjectFolders(app, it, link == Link.Online) { folders = null } }
    if (adding) AddProject(app, link == Link.Online) { adding = false }
    rename?.let { row -> Rename(row.title, { rename = null }) { app.core.rename(row.id, it) } }
    delete?.let { (row, what) ->
        AlertDialog(
            { delete = null },
            title = { Text("Delete “${row.title}”?") }, text = { Text(what) },
            confirmButton = {
                val red = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)
                TextButton({
                    delete = null
                    app.core.delete(row.id)
                }, colors = red) { Text("Delete") }
            },
            dismissButton = { TextButton({ delete = null }) { Text("Cancel") } },
        )
    }
    settle?.let { (row, working) ->
        AlertDialog(
            { settle = null },
            title = { Text(if (working == 1) "1 is still working" else "$working are still working") },
            text = { Text(if (working == 1) "Settling stops it." else "Settling stops them.") },
            confirmButton = {
                TextButton({
                    settle = null
                    app.core.settle(row.id, true)
                }) { Text("Stop and settle") }
            },
            dismissButton = { TextButton({ settle = null }) { Text("Cancel") } },
        )
    }
}

/** What a held thread can do: the desktop shows it when the mouse is over a thread. */
@Composable
private fun BoxScope.Menu(
    app: App, row: ListItem.Thread, online: Boolean, onClose: () -> Unit, onRename: () -> Unit, onDelete: (String) -> Unit,
    onStop: (Int) -> Unit,
) {
    val menu = app.core.menu(row.id) ?: return
    Box(Modifier.matchParentSize().wrapContentWidth(Alignment.End)) {
        HoldMenu(online, onClose, DpOffset((-14).dp, 0.dp)) { item ->
            menu.pinned?.let { on ->
                item(R.drawable.pin, if (on) "Unpin" else "Pin") { app.core.pin(row.id, !on) }
            }
            menu.settled?.let { on ->
                val icon = if (on) R.drawable.circle else R.drawable.circle_check
                item(icon, if (on) "Reopen" else "Settle") {
                    val working = if (on) 0 else app.core.stillWorking(row.id).toInt()
                    if (working == 0) app.core.settle(row.id, !on) else onStop(working)
                }
            }
            item(R.drawable.pencil, "Rename", onRename)
            if (menu.branch) {
                item(R.drawable.list_tree, "New sub-thread") { app.core.subThread(row.id) }
                item(R.drawable.git_fork, "Fork thread") { app.core.fork(row.id) }
            }
            menu.project?.let { id ->
                val on = app.core.showsAbove(id)
                item(R.drawable.layers, if (on) "Hide requests from below" else "Show requests from below") {
                    app.core.showAbove(id, !on)
                }
            }
            menu.archived?.let { on ->
                val icon = if (on) R.drawable.archive_restore else R.drawable.archive
                item(icon, if (on) "Restore" else "Archive") { app.core.archive(row.id, !on) }
            }
            menu.delete?.let { what -> item(R.drawable.trash, "Delete") { onDelete(what) } }
        }
    }
}

/** `empty`: no name is an answer too. */
@Composable
fun Rename(
    old: String, onClose: () -> Unit, empty: Boolean = false, title: String = "", hint: String = "",
    confirm: String = "Rename", cancel: String = "Cancel", outside: Boolean = true, onRename: (String) -> Unit,
) {
    var typed by rememberSaveable { mutableStateOf(old) }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    Holds(true)
    AlertDialog(
        onClose,
        properties = DialogProperties(dismissOnClickOutside = outside),
        title = if (title.isEmpty()) null else ({ Text(title) }),
        text = { Field(typed, { typed = it }, hint, Modifier.fillMaxWidth().focusRequester(focus)) },
        confirmButton = {
            TextButton({
                onClose()
                onRename(typed)
            }, enabled = empty || typed.isNotBlank()) { Text(confirm) }
        },
        dismissButton = { TextButton(onClose) { Text(cancel) } },
    )
}

@Composable
private fun ProjectRow(row: ListItem.Project, onFolders: () -> Unit, onNew: () -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(Modifier.weight(1f), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
            Text(
                row.name, Modifier.weight(1f, fill = false), color = muted, fontWeight = FontWeight.SemiBold,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (row.asking > 0u) Ring(row.asking)
        }
        IconButton(onFolders) {
            Icon(painterResource(R.drawable.folder), "Folders of ${row.name}", Modifier.size(18.dp), tint = muted)
        }
        IconButton(onNew) {
            Icon(painterResource(R.drawable.plus), "New thread in ${row.name}", Modifier.size(18.dp), tint = muted)
        }
    }
}

/** Heads threads at the end of the list, which show when it is tapped. */
@Composable
private fun Fold(icon: Int, text: String, open: Boolean, onClick: () -> Unit) = Line(0, onClick) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Icon(painterResource(icon), null, Modifier.size(18.dp), tint = muted)
    Text(text, Modifier.weight(1f), muted)
    val chevron = if (open) R.drawable.chevron_up else R.drawable.chevron_down
    Icon(painterResource(chevron), null, Modifier.size(16.dp), tint = muted)
}

/** A row of the list; one under another thread hangs from a line. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Line(
    depth: Int, onClick: () -> Unit, onHold: (() -> Unit)? = null, held: Boolean = false,
    content: @Composable RowScope.() -> Unit,
) {
    val rail = MaterialTheme.colorScheme.outlineVariant
    val back = if (held) MaterialTheme.colorScheme.surfaceContainerHigh else Color.Transparent
    Row(
        Modifier.fillMaxWidth().background(back)
            .combinedClickable(onLongClickLabel = "More", onLongClick = onHold, onClick = onClick).drawBehind {
            for (level in 1..depth) {
                val x = (INDENT * level).toPx()
                drawLine(rail, Offset(x, 0f), Offset(x, size.height), 1.dp.toPx())
            }
        }.height(if (depth == 0) 52.dp else 48.dp)
            .padding(start = if (depth == 0) 20.dp else INDENT * depth + 16.dp, end = 20.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
        content = content,
    )
}

private val INDENT = 26.dp

@Composable
private fun RowScope.Title(text: String, colour: Color = Color.Unspecified, bold: Boolean = false, mark: @Composable () -> Unit = {}) {
    Row(
        Modifier.weight(1f),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text, Modifier.weight(1f, fill = false).then(if (bold) Modifier.semantics { stateDescription = "New" } else Modifier),
            colour, fontWeight = if (bold) FontWeight.Bold else null, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        mark()
    }
}

@Composable
private fun RowScope.ThreadLine(row: ListItem.Thread) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Title(row.title, if (row.archived) muted else Color.Unspecified, row.unread) {
        if (row.pinned) Icon(painterResource(R.drawable.pin), "Pinned", Modifier.size(16.dp), tint = muted)
        if (row.settled) Icon(painterResource(R.drawable.circle_check), "Settled", Modifier.size(16.dp), tint = muted)
    }
    if (row.folded > 0u) {
        Text(
            row.folded.toString(),
            Modifier.semantics { contentDescription = "${row.folded} more under it" }
                .background(MaterialTheme.colorScheme.surfaceContainerHigh, CircleShape)
                .widthIn(min = 20.dp).padding(horizontal = 5.dp, vertical = 2.dp),
            color = muted, style = MaterialTheme.typography.labelSmall, textAlign = TextAlign.Center,
        )
    }
    when {
        row.status == Status.NEEDS_YOU -> Dot()
        row.asking > 0u -> Ring(row.asking)
        row.status == Status.WORKING -> Spinner()
        row.failed -> Text("Failed", color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
        else -> Text(row.age, color = muted, style = MaterialTheme.typography.bodySmall)
    }
}
