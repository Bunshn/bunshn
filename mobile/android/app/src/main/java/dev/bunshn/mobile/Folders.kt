package dev.bunshn.mobile

import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Button
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Folder
import uniffi.bunshn_mobile_core.Look

/** The folders a project works in, to add to or take from, and where its requests show. */
@Composable
fun ProjectFolders(app: App, id: String, online: Boolean, onClose: () -> Unit) {
    val version = app.changes()
    val its = remember(version, id) { app.core.projectFolders(id) }
    val above = remember(version, id) { app.core.showsAbove(id) }
    LaunchedEffect(its == null) { if (its == null) onClose() }
    if (its == null) return
    var adding by rememberSaveable { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    // Repositories in its own folder belong to it as they are.
    val inside by produceState(emptyList<Folder>(), its.own?.path, online) {
        its.own?.let { own -> if (online) attempt({}) { value = app.core.look(own.path, id).inside.filter { it.git } } }
    }
    Sheet(onClose) {
        if (adding) {
            Browser(app, id, online, { app.core.addFolder(id, it) }) { adding = false }
            return@Sheet
        }
        LazyColumn(Modifier.weight(1f, fill = false)) {
            item {
                val own = its.own
                if (own != null) FolderLine(R.drawable.folder, own.name, "Agents start here")
                else FolderLine(R.drawable.folder, "No folder", "Each thread works in an empty one of its own")
            }
            items(inside) { FolderLine(R.drawable.folder_git_2, it.name, "", Modifier.padding(start = 29.dp)) }
            items(its.more, { it.path }) { folder ->
                FolderLine(R.drawable.folder, folder.name, folder.path) {
                    IconButton({
                        scope.launch {
                            busy = true
                            error = ""
                            attempt({ error = it }) { app.core.removeFolder(id, folder.path) }
                            busy = false
                        }
                    }, enabled = online && !busy) {
                        Icon(painterResource(R.drawable.x), "Take ${folder.name} out", Modifier.size(18.dp))
                    }
                }
            }
        }
        ErrorNote(error)
        OutlinedButton(
            { adding = true }, Modifier.fillMaxWidth().padding(top = 10.dp).height(44.dp), online && !busy, BOX,
        ) { Text("Add folder") }
        Row(
            Modifier.fillMaxWidth().toggleable(above, role = Role.Switch) { app.core.showAbove(id, it) }
                .padding(top = 8.dp).heightIn(min = 48.dp),
            Arrangement.spacedBy(11.dp), Alignment.CenterVertically,
        ) {
            Text("Show requests in the threads above", Modifier.weight(1f))
            Switch(above, null)
        }
    }
}

/** Choose a folder on the computer to be a project. */
@Composable
fun AddProject(app: App, online: Boolean, onClose: () -> Unit) =
    Sheet(onClose) { close -> Browser(app, null, online, { app.core.addProject(it) }, close) }

/** Looks around the computer's folders, for one to add to `project`, or for a new project. */
@Composable
private fun ColumnScope.Browser(
    app: App, project: String?, online: Boolean, add: suspend (String) -> Unit, onAdded: () -> Unit,
) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    var at by rememberSaveable { mutableStateOf<String?>(null) }
    var look by remember { mutableStateOf<Look?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    LaunchedEffect(at, online) {
        if (!online) return@LaunchedEffect
        error = ""
        attempt({
            error = it
            // Still where it was, so that the next tap on the same folder tries again.
            look?.let { there -> at = there.here.path }
        }) { look = app.core.look(at, project) }
    }
    val go = { path: String -> at = path }
    val here = look
    if (here == null) {
        Box(Modifier.fillMaxWidth().height(320.dp), Alignment.Center) { if (error.isEmpty()) Spinner(24.dp) else ErrorNote(error) }
        return
    }
    Row(Modifier.padding(bottom = 6.dp).horizontalScroll(rememberScrollState()), Arrangement.spacedBy(8.dp)) {
        for (place in here.places) Text(
            place.name,
            Modifier.clip(CircleShape).border(1.dp, MaterialTheme.colorScheme.outlineVariant, CircleShape)
                .clickable(online, role = Role.Button) { go(place.path) }.padding(horizontal = 13.dp, vertical = 9.dp),
            fontSize = 14.sp, maxLines = 1,
        )
    }
    val up = if (here.up.isEmpty()) null else ({ go(here.up) })
    FolderLine(
        if (up == null) R.drawable.folder else R.drawable.arrow_left, here.here.name, here.here.path,
        Modifier.clickable(online && up != null, "Up", Role.Button) { up?.invoke() },
    )
    // Another folder starts at its top.
    key(here.here.path) {
        // It keeps its height, or the button would move from folder to folder.
        LazyColumn(Modifier.weight(1f, fill = false).height(320.dp)) {
            if (here.inside.isEmpty()) item { Text("No folders in it", Modifier.padding(vertical = 12.dp), color = muted, fontSize = 14.sp) }
            items(here.inside) { folder ->
                FolderLine(
                    if (folder.git) R.drawable.folder_git_2 else R.drawable.folder, folder.name, "",
                    Modifier.clickable(online, role = Role.Button) { go(folder.path) },
                    if (folder.git) MaterialTheme.colorScheme.primary else muted,
                ) { Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = muted) }
            }
        }
    }
    ErrorNote(error)
    Button({
        scope.launch {
            busy = true
            error = ""
            attempt({ error = it }) {
                add(here.here.path)
                onAdded()
            }
            busy = false
        }
    }, Modifier.fillMaxWidth().padding(top = 10.dp).height(44.dp), online && here.free && !busy, BOX) {
        Text("Add “${here.here.name}”", maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun FolderLine(
    icon: Int, name: String, hint: String, modifier: Modifier = Modifier,
    tint: Color = MaterialTheme.colorScheme.onSurfaceVariant, tail: @Composable () -> Unit = {},
) = Row(
    modifier.fillMaxWidth().heightIn(min = 48.dp), Arrangement.spacedBy(11.dp), Alignment.CenterVertically,
) {
    Icon(painterResource(icon), null, Modifier.size(18.dp), tint = tint)
    Column(Modifier.weight(1f).padding(vertical = 5.dp)) {
        Text(name, maxLines = 1, overflow = TextOverflow.Ellipsis)
        // The end of a path says the most.
        if (hint.isNotEmpty()) Text(
            hint, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp,
            maxLines = 1, overflow = TextOverflow.StartEllipsis,
        )
    }
    tail()
}

/** Do what may fail: `failed` hears why. */
private suspend fun attempt(failed: (String) -> Unit, act: suspend () -> Unit) = try {
    act()
} catch (e: CancellationException) {
    throw e
} catch (e: Exception) {
    failed(why(e))
}
