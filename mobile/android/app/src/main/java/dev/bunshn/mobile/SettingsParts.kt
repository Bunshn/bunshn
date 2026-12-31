package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.ComputerInfo
import uniffi.bunshn_mobile_core.Link

/** A value of a setting; `hint` where its name is not enough. */
class Option<T>(val value: T, val name: String, val hint: String = "")

/** `size` with large text, but no more than `most`: for what has no room to grow. */
@Composable
fun capped(size: TextUnit, most: Dp) = with(LocalDensity.current) { if (size.toDp() > most) most.toSp() else size }

/** A page of the settings: its title, a way back, and lines that scroll. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsPage(
    title: String, onBack: () -> Unit, actions: @Composable RowScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    BackHandler(onBack = onBack)
    Scaffold(topBar = {
        TopAppBar(
            {
                Text(
                    title, style = MaterialTheme.typography.titleMedium, fontSize = capped(16.sp, 24.dp), maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            navigationIcon = { IconButton(onBack) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
            actions = actions, expandedHeight = 56.dp,
        )
    }) { inner ->
        Column(
            Modifier.padding(inner).fillMaxSize().verticalScroll(rememberScrollState())
                .padding(start = 18.dp, end = 18.dp, bottom = 16.dp),
            content = content,
        )
    }
}

/** Lines under a heading. */
@Composable
fun Group(name: String, content: @Composable () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Text(
        name, Modifier.padding(top = 10.dp, bottom = 3.dp).semantics { heading() }, colours.onSurfaceVariant,
        fontSize = 13.sp, lineHeight = 17.sp, fontWeight = FontWeight.SemiBold,
    )
    content()
    HorizontalDivider(color = colours.outlineVariant)
}

/** A line of the settings: what it is about, and what is set. */
@Composable
fun Setting(
    label: String, modifier: Modifier = Modifier, hint: String = "", icon: Int? = null, dot: Link? = null,
    colour: Color = Color.Unspecified, value: @Composable RowScope.() -> Unit = {},
) {
    val colours = MaterialTheme.colorScheme
    HorizontalDivider(color = colours.outlineVariant)
    Row(
        modifier.fillMaxWidth().heightIn(min = 48.dp).padding(vertical = if (hint.isEmpty()) 0.dp else 3.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(
            painterResource(icon), null, Modifier.padding(end = 8.dp).size(20.dp), tint = colours.onSurfaceVariant,
        )
        Column(Modifier.weight(1f)) {
            Row(horizontalArrangement = Arrangement.spacedBy(7.dp), verticalAlignment = Alignment.CenterVertically) {
                if (dot != null) LinkDot(dot)
                Text(label, color = colour)
            }
            if (hint.isNotEmpty()) Text(hint, color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp)
        }
        value()
    }
}

/** A line that leads on. */
@Composable
fun Nav(label: String, onClick: () -> Unit, hint: String = "", icon: Int? = null, dot: Link? = null) =
    Setting(label, Modifier.clickable(role = Role.Button, onClick = onClick), hint, icon, dot) {
        Icon(
            painterResource(R.drawable.chevron_right), null, Modifier.size(15.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }

@Composable
fun Toggle(label: String, on: Boolean, hint: String = "", onChange: (Boolean) -> Unit) =
    Setting(label, Modifier.toggleable(on, role = Role.Switch, onValueChange = onChange), hint) { Switch(on, null) }

/** A setting with a few values: a tap lists them. */
@Composable
fun <T> Choice(label: String, options: List<Option<T>>, value: T, hint: String = "", onPick: (T) -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    var open by remember { mutableStateOf(false) }
    Setting(label, Modifier.clickable(onClickLabel = "Change") { open = true }, hint) {
        Text(options.firstOrNull { it.value == value }?.name ?: "", color = muted, fontSize = 15.sp)
        Icon(painterResource(R.drawable.chevron_down), null, Modifier.size(15.dp), tint = muted)
    }
    if (open) Sheet({ open = false }) { close ->
        for (its in options) Pickable(its.name, its.value == value, its.hint) {
            onPick(its.value)
            close()
        }
    }
}

/** What something is, to read. Greyed where the computer it is of cannot say. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Info(label: String, value: String, grey: Boolean = false, modifier: Modifier = Modifier) {
    val colours = MaterialTheme.colorScheme
    HorizontalDivider(color = colours.outlineVariant)
    // A value that does not fit beside its name goes below it.
    FlowRow(
        modifier.fillMaxWidth().heightIn(min = 48.dp).padding(vertical = 4.dp),
        Arrangement.SpaceBetween, Arrangement.Center, itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, Modifier.padding(end = 12.dp), if (grey) colours.onSurface.copy(alpha = .4f) else Color.Unspecified)
        Text(value, color = colours.onSurfaceVariant.copy(alpha = if (grey) .5f else 1f), fontSize = 15.sp)
    }
}

/** How a computer is, in a word. */
fun Link.word() = when (this) {
    Link.Online -> "Connected"
    Link.Connecting -> "Connecting"
    is Link.Offline -> "Offline"
    else -> "Not connected"
}

@Composable
fun LinkDot(link: Link, said: Boolean = false) {
    val colours = MaterialTheme.colorScheme
    val colour = when (link) {
        Link.Online -> colours.secondary
        Link.Connecting -> colours.outline
        else -> colours.error
    }
    // Not read out where the word stands beside it.
    val named = if (said) Modifier else Modifier.semantics { contentDescription = link.word() }
    Box(named.size(8.dp).background(colour, CircleShape))
}

/** Which computer a page is about, where there is more than one. Another one is then in use. */
@Composable
fun ComputerPicker(app: App, version: Int) {
    val computers = remember(version) { app.core.computers() }
    val current = computers.find { it.current } ?: return
    if (computers.size < 2) return
    var pick by remember { mutableStateOf(false) }
    TextButton({ pick = true }) {
        Text(current.name, Modifier.widthIn(max = 130.dp), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Icon(painterResource(R.drawable.chevron_down), "Another computer", Modifier.padding(start = 6.dp).size(14.dp))
    }
    if (pick) Sheet({ pick = false }) { close ->
        for (its: ComputerInfo in computers) Pickable(its.name, its.current, its.wrong() ?: "") {
            app.switchTo(its.id)
            close()
        }
    }
}
