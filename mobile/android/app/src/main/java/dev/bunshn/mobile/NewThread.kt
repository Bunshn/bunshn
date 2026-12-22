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
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Part
import uniffi.bunshn_mobile_core.Pick
import uniffi.bunshn_mobile_core.Setup

/** The empty chat of a new thread. The keyboard may leave no room for it. */
@Composable
fun Greeting(project: String, modifier: Modifier) = BoxWithConstraints(modifier.fillMaxSize(), Alignment.Center) {
    if (maxHeight > 130.dp) Column(
        Modifier.padding(horizontal = 30.dp), Arrangement.spacedBy(14.dp), Alignment.CenterHorizontally,
    ) {
        Icon(
            painterResource(R.drawable.sparkles), null, Modifier.size(38.dp),
            tint = MaterialTheme.colorScheme.primary,
        )
        Text(
            "What should we work on in $project?", fontSize = 21.sp, lineHeight = 28.sp,
            fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center,
        )
    }
}

private fun mark(harness: String) = when (harness) {
    "claude" -> R.drawable.claude
    "opencode" -> R.drawable.opencode
    "codex" -> R.drawable.codex
    else -> R.drawable.grok
}

/** What a new thread starts with. A tap changes it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Choices(app: App, setup: Setup, project: String, online: Boolean) {
    var open by rememberSaveable { mutableStateOf<Part?>(null) }
    FlowRow(Modifier.padding(bottom = 6.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
        if (setup.movable) Chip(R.drawable.folder, "Project", project) { open = Part.PROJECT }
        Chip(mark(setup.harness), "Agent", setup.agent) { open = Part.HARNESS }
        Chip(R.drawable.shield_check, "Permissions", setup.mode) { open = Part.MODE }
        val place = if (setup.worktree) R.drawable.folder_git_2 else R.drawable.laptop
        Chip(place, "Checkout", setup.checkout) { open = Part.CHECKOUT }
    }
    open?.let { Sheet(app, it, online) { open = null } }
}

@Composable
private fun Chip(icon: Int, what: String, text: String, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.clip(CircleShape).background(colours.surfaceContainer)
            .border(1.dp, colours.outlineVariant, CircleShape)
            .clickable(onClickLabel = "Change", role = Role.Button, onClick = onClick)
            .heightIn(min = 36.dp).padding(start = 11.dp, end = 10.dp),
        Arrangement.spacedBy(7.dp), Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), what, Modifier.size(15.dp), tint = colours.onSurfaceVariant)
        Text(
            text, Modifier.weight(1f, fill = false), fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Icon(painterResource(R.drawable.chevron_down), null, Modifier.size(13.dp), tint = colours.onSurfaceVariant)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Sheet(app: App, part: Part, online: Boolean, onClose: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    val state = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    LaunchedEffect(online) { app.core.askPicks(part) }
    // A sheet has a window of its own, with the phone's text size and not the app's.
    val density = LocalDensity.current
    ModalBottomSheet(
        onClose, sheetState = state, shape = RoundedCornerShape(topStart = 22.dp, topEnd = 22.dp),
        containerColor = colours.surfaceContainer, contentColor = colours.onSurface,
        dragHandle = {
            Box(Modifier.padding(top = 10.dp, bottom = 14.dp).size(36.dp, 4.dp).background(colours.outline, CircleShape))
        },
    ) {
        CompositionLocalProvider(LocalDensity provides density) {
            Column(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 16.dp)) {
                if (part == Part.HARNESS) Agent(app) else {
                    val picks = picks(app, part)
                    Picks(picks, if (part == Part.CHECKOUT) "New worktree from" else null) {
                        app.core.pick(part, it.id)
                        scope.launch { state.hide() }.invokeOnCompletion { onClose() }
                    }
                }
            }
        }
    }
}

@Composable
private fun picks(app: App, part: Part): List<Pick> {
    val version by app.version.collectAsState()
    return remember(version) { app.core.picks(part) }
}

/** A list to choose from. `rest` says what those after the first have in common. */
@Composable
private fun ColumnScope.Picks(picks: List<Pick>, rest: String?, onPick: (Pick) -> Unit) {
    val colours = MaterialTheme.colorScheme
    LazyColumn(Modifier.weight(1f, fill = false)) {
        itemsIndexed(picks) { i, its ->
            if (i == 1 && rest != null) Text(
                rest, Modifier.padding(top = 10.dp, bottom = 4.dp), color = colours.onSurfaceVariant, fontSize = 13.sp,
            )
            Row(
                Modifier.fillMaxWidth().selectable(its.on, role = Role.RadioButton) { onPick(its) }.heightIn(min = 46.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Text(its.name, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (its.on) Icon(painterResource(R.drawable.check), null, Modifier.size(20.dp), tint = colours.primary)
            }
        }
    }
}

/** The harness, its model and how hard it thinks: all three can be changed before it is closed. */
@Composable
private fun ColumnScope.Agent(app: App) {
    val colours = MaterialTheme.colorScheme
    Row(Modifier.padding(bottom = 12.dp), Arrangement.spacedBy(8.dp)) {
        val shape = RoundedCornerShape(12.dp)
        for (its in picks(app, Part.HARNESS)) Column(
            Modifier.weight(1f).alpha(if (its.missing) .5f else 1f).clip(shape)
                .border(if (its.on) 1.5.dp else 1.dp, if (its.on) colours.primary else colours.outlineVariant, shape)
                .selectable(its.on, !its.missing, Role.RadioButton) { app.core.pick(Part.HARNESS, its.id) }
                .height(if (its.missing) 86.dp else 70.dp),
            Arrangement.spacedBy(6.dp, Alignment.CenterVertically), Alignment.CenterHorizontally,
        ) {
            Icon(painterResource(mark(its.id)), null, Modifier.size(22.dp))
            // "Claude Code" does not fit, and its mark says it too.
            Text(its.name.removeSuffix(" Code"), fontSize = 13.sp, lineHeight = 16.sp, maxLines = 1)
            if (its.missing) Text("not installed", fontSize = 11.sp, lineHeight = 13.sp, maxLines = 1)
        }
    }
    Picks(picks(app, Part.MODEL), null) { app.core.pick(Part.MODEL, it.id) }
    val shape = RoundedCornerShape(10.dp)
    Row(Modifier.padding(top = 8.dp).clip(shape).border(1.dp, colours.outlineVariant, shape)) {
        for (its in picks(app, Part.EFFORT)) Box(
            // As wide as its word needs.
            Modifier.weight(its.name.length + 2f).background(if (its.on) colours.surfaceContainerHigh else colours.surfaceContainer)
                .selectable(its.on, role = Role.RadioButton) { app.core.pick(Part.EFFORT, its.id) }.heightIn(min = 38.dp),
            Alignment.Center,
        ) { Text(its.name, fontSize = 13.5.sp, maxLines = 1) }
    }
}
