package dev.bunshn.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.Part
import uniffi.bunshn_mobile_core.Pick
import uniffi.bunshn_mobile_core.Runs
import uniffi.bunshn_mobile_core.Setup

/** The empty chat of a new thread. The keyboard may leave no room for it. */
@Composable
fun Greeting(project: String, agents: String, modifier: Modifier) = BoxWithConstraints(modifier.fillMaxSize(), Alignment.Center) {
    if (maxHeight > 130.dp) Column(
        Modifier.padding(horizontal = 30.dp), Arrangement.spacedBy(14.dp), Alignment.CenterHorizontally,
    ) {
        Icon(
            painterResource(R.drawable.sparkles), null, Modifier.size(38.dp),
            tint = MaterialTheme.colorScheme.primary,
        )
        Text(
            if (project.isEmpty()) "What should we work on?" else "What should we work on in $project?", fontSize = 21.sp, lineHeight = 28.sp,
            fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center,
        )
        // Before the first thread: which agents are ready.
        if (agents.isNotEmpty()) Text(
            agents, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 14.sp, lineHeight = 20.sp,
            textAlign = TextAlign.Center,
        )
    }
}

fun mark(harness: String) = when (harness) {
    "claude" -> R.drawable.claude
    "opencode" -> R.drawable.opencode
    "codex" -> R.drawable.codex
    "antigravity" -> R.drawable.antigravity
    else -> R.drawable.grok
}

/** What a new thread starts with. A tap changes it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Choices(app: App, setup: Setup, project: String, online: Boolean) {
    var open by rememberSaveable { mutableStateOf<Part?>(null) }
    // The project whose folders are shown.
    var folders by rememberSaveable { mutableStateOf<String?>(null) }
    var adding by rememberSaveable { mutableStateOf(false) }
    FlowRow(Modifier.padding(bottom = 6.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
        if (setup.movable) Chip(R.drawable.folder, "Project", project) { open = Part.PROJECT }
        Chip(mark(setup.harness), "Agent", setup.agent) { open = Part.HARNESS }
        Chip(R.drawable.shield_check, "Permissions", setup.mode) { open = Part.MODE }
        val place = if (setup.worktree) R.drawable.folder_git_2 else R.drawable.laptop
        if (setup.checkout.isNotEmpty()) Chip(place, "Checkout", setup.checkout) { open = Part.CHECKOUT }
    }
    open?.let { part ->
        LaunchedEffect(online) { app.core.askPicks(part) }
        Sheet({ open = null }) { close ->
            if (part == Part.HARNESS) Agent(app) else {
                val tail: @Composable (Pick) -> Unit = {
                    if (part == Part.PROJECT && app.core.projectFolders(it.id) != null) IconButton({
                        open = null
                        folders = it.id
                    }) {
                        Icon(
                            painterResource(R.drawable.folder), "Folders of ${it.name}", Modifier.size(18.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                Picks(picks(app, part), if (part == Part.CHECKOUT) "New worktree from" else null, tail = tail) {
                    app.core.pick(part, it.id)
                    close()
                }
                if (part == Part.PROJECT) Row(
                    Modifier.fillMaxWidth().clickable(online, role = Role.Button) {
                        open = null
                        adding = true
                    }.alpha(if (online) 1f else .5f).heightIn(min = 46.dp),
                    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
                ) {
                    Icon(painterResource(R.drawable.plus), null, Modifier.size(18.dp))
                    Text("Add project…")
                }
            }
        }
    }
    folders?.let { ProjectFolders(app, it, online) { folders = null } }
    if (adding) AddProject(app, online) { adding = false }
}

/** What a thread runs on, in its text box. A tap changes it, on the computer: not while offline. */
@Composable
fun AgentButton(app: App, runs: Runs, online: Boolean) {
    var open by rememberSaveable(online) { mutableStateOf(false) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        Modifier.alpha(if (online) 1f else .5f).clip(CircleShape)
            .clickable(online, "Change", Role.Button) { open = true }
            .heightIn(min = 44.dp).padding(horizontal = 8.dp),
        Arrangement.spacedBy(7.dp), Alignment.CenterVertically,
    ) {
        Icon(painterResource(mark(runs.harness)), "Agent", Modifier.size(15.dp), tint = muted)
        // On a small phone, beside Stop, there is only room for the model.
        Text(runs.model.replace("· ", "·\u00a0"), Modifier.weight(1f, fill = false), color = muted, fontSize = 14.sp, maxLines = 1)
        if (runs.mode != "Default" || runs.limits.isNotEmpty())
            Icon(painterResource(R.drawable.shield_check), "Permissions: ${runs.mode}", Modifier.size(15.dp), tint = muted)
    }
    if (open) {
        LaunchedEffect(Unit) { app.core.askPicks(Part.HARNESS) }
        Sheet({ open = false }) { Agent(app, runs) }
    }
}

@Composable
fun Chip(icon: Int, what: String, text: String, enabled: Boolean = true, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.clip(CircleShape).background(colours.surfaceContainer)
            .border(1.dp, colours.outlineVariant, CircleShape)
            .clickable(enabled, "Change", Role.Button, onClick = onClick)
            .heightIn(min = 36.dp).padding(start = 11.dp, end = 10.dp),
        Arrangement.spacedBy(7.dp), Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), what, Modifier.size(15.dp), tint = colours.onSurfaceVariant)
        Text(
            text, Modifier.weight(1f, fill = false), fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (enabled) Icon(
            painterResource(R.drawable.chevron_down), null, Modifier.size(13.dp), tint = colours.onSurfaceVariant,
        )
    }
}

@Composable
private fun picks(app: App, part: Part, search: String = ""): List<Pick> {
    val version = app.changes()
    return remember(version, search) { app.core.picks(part, search) }
}

/** A list to choose from. `rest` says what those after the first have in common. */
@Composable
private fun ColumnScope.Picks(
    picks: List<Pick>, rest: String?, modifier: Modifier = Modifier, tail: @Composable (Pick) -> Unit = {},
    onPick: (Pick) -> Unit,
) {
    LazyColumn(Modifier.weight(1f, fill = false).then(modifier)) {
        if (picks.isEmpty()) item {
            Text(
                "No match", Modifier.padding(vertical = 12.dp), fontSize = 14.sp,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        itemsIndexed(picks) { i, its ->
            if (i == 1 && rest != null) Text(
                rest, Modifier.padding(top = 10.dp, bottom = 4.dp), fontSize = 13.sp,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Pickable(its.name, its.on, tail = { tail(its) }) { onPick(its) }
        }
    }
}

/** The harness, its model and how hard it thinks, and with `runs` what a thread that is made may
 * do: all can be changed before it is closed. */
@Composable
fun ColumnScope.Agent(app: App, runs: Runs? = null) {
    val colours = MaterialTheme.colorScheme
    val harnesses = picks(app, Part.HARNESS)
    // It scrolls sideways: there may be more than fit. The chosen one is in sight.
    val row = rememberLazyListState((harnesses.indexOfFirst { it.on } - 2).coerceAtLeast(0))
    LazyRow(Modifier.padding(bottom = 12.dp), row, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        val shape = RoundedCornerShape(12.dp)
        items(harnesses, key = { it.id }) { its -> Column(
            Modifier.widthIn(min = 76.dp).alpha(if (its.free) 1f else .5f).clip(shape)
                .background(if (its.listed && !its.on) colours.surfaceContainerHighest else Color.Transparent)
                .border(if (its.on) 1.5.dp else 1.dp, if (its.on) colours.primary else colours.outlineVariant, shape)
                .selectable(its.on, its.free, Role.RadioButton) { app.core.pick(Part.HARNESS, its.id) }
                .height(if (harnesses.any { it.missing }) 86.dp else 70.dp).padding(horizontal = 10.dp),
            Arrangement.spacedBy(6.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
        ) {
            Icon(painterResource(mark(its.id)), null, Modifier.size(22.dp))
            // "Claude Code" does not fit, and its mark says it too.
            Text(its.name.removeSuffix(" Code"), fontSize = 13.sp, lineHeight = 16.sp, maxLines = 1)
            if (its.missing) Text("not installed", fontSize = 11.sp, lineHeight = 13.sp, maxLines = 1)
        } }
    }
    val listed = harnesses.find { it.listed }
    val note = when {
        listed?.on == false ->
            (if (runs?.begun == true) "${listed.name} will not know what was said so far. " else "") + "Pick a model to switch."
        harnesses.any { !it.free && !it.missing } -> "Another agent can take over when this turn is done"
        else -> null
    }
    if (note != null) Text(
        note, Modifier.padding(bottom = 8.dp), color = colours.onSurfaceVariant, fontSize = 14.sp, lineHeight = 19.sp,
    )
    // Another harness has other models.
    var search by rememberSaveable(listed?.id) { mutableStateOf("") }
    // More than a small phone shows at once.
    val many = picks(app, Part.MODEL).size > 9
    if (many) Field(search, { search = it }, "Search", Modifier.fillMaxWidth().padding(bottom = 4.dp))
    // It keeps its height while the search shortens the list: the field would move otherwise. The
    // last line is cut in two, so the list is seen to go on.
    Picks(picks(app, Part.MODEL, search), null, if (many) Modifier.height(440.dp) else Modifier) {
        app.core.pick(Part.MODEL, it.id)
    }
    val version = app.changes()
    val thinks = remember(version) { app.core.thinks() }
    if (thinks.row) {
        Text("Effort", Modifier.padding(top = 12.dp), color = colours.onSurfaceVariant, fontSize = 13.sp)
        Segments(app, Part.EFFORT)
    }
    thinks.extra?.let { extra ->
        Row(
            Modifier.fillMaxWidth().padding(top = 8.dp)
                .toggleable(extra.on, role = Role.Switch) { app.core.pick(Part.EXTRA, it.toString()) }
                .heightIn(min = 48.dp),
            Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
        ) {
            Column(Modifier.weight(1f)) {
                Text(extra.name, fontSize = 15.sp)
                Text(extra.note, color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp)
            }
            Switch(extra.on, null)
        }
    }
    if (runs == null) return
    val what = if (runs.limits.isEmpty()) "Permissions" else "Permissions · ${runs.limits}"
    Text(what, Modifier.padding(top = 12.dp), color = colours.onSurfaceVariant, fontSize = 13.sp)
    Segments(app, Part.MODE)
}

/** The few picks of a part, side by side. */
@Composable
private fun Segments(app: App, part: Part) {
    val colours = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(10.dp)
    val ruler = rememberTextMeasurer()
    val style = LocalTextStyle.current.copy(fontSize = 13.5.sp)
    val picks = picks(app, part)
    // Another harness is looked at: its row is empty, at the same height.
    if (picks.isEmpty()) return Spacer(Modifier.padding(top = 8.dp).height(40.dp))
    Row(
        Modifier.padding(top = 8.dp).height(IntrinsicSize.Min).clip(shape).border(1.dp, colours.outlineVariant, shape),
    ) {
        // Six words fit only if each has the room it needs. "Default (Medium)" takes two lines.
        for (its in picks) Box(
            Modifier.weight(ruler.measure(its.name.substringBefore(" ("), style).size.width + 24f).fillMaxHeight()
                .alpha(if (its.free) 1f else .4f)
                .background(if (its.on) colours.surfaceContainerHigh else colours.surfaceContainer)
                .selectable(its.on, its.free, Role.RadioButton) { app.core.pick(part, its.id) }.heightIn(min = 40.dp),
            Alignment.Center,
        ) { Text(its.name.replace(" (", "\n("), style = style, maxLines = 2, textAlign = TextAlign.Center) }
    }
}
