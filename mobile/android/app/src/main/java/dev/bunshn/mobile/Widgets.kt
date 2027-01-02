package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.LineIs
import uniffi.bunshn_mobile_core.WidgetMark
import uniffi.bunshn_mobile_core.Widget
import uniffi.bunshn_mobile_core.WidgetDid
import uniffi.bunshn_mobile_core.WidgetLine
import uniffi.bunshn_mobile_core.WidgetPress

/** The names that a widget can give, `ICONS` in `bunshn_client::widgets`. */
fun widgetIcon(name: String) = when (name) {
    "archive" -> R.drawable.archive
    "bell" -> R.drawable.bell
    "book-open" -> R.drawable.book_open
    "bot" -> R.drawable.bot
    "brain" -> R.drawable.brain
    "bug" -> R.drawable.bug
    "check" -> R.drawable.check
    "circle-alert" -> R.drawable.circle_alert
    "circle-check" -> R.drawable.circle_check
    "clock" -> R.drawable.clock
    "download" -> R.drawable.download
    "eye" -> R.drawable.eye
    "file-diff" -> R.drawable.file_diff
    "file-text" -> R.drawable.file_text
    "folder" -> R.drawable.folder
    "gauge" -> R.drawable.gauge
    "git-branch" -> R.drawable.git_branch
    "git-pull-request" -> R.drawable.git_pull_request
    "globe" -> R.drawable.globe
    "image" -> R.drawable.image
    "info" -> R.drawable.info
    "list-checks" -> R.drawable.list_checks
    "message-circle" -> R.drawable.message_circle
    "notebook-pen" -> R.drawable.notebook_pen
    "palette" -> R.drawable.palette
    "pin" -> R.drawable.pin
    "play" -> R.drawable.play
    "search" -> R.drawable.search
    "settings" -> R.drawable.settings
    "sparkles" -> R.drawable.sparkles
    "split" -> R.drawable.split
    "terminal" -> R.drawable.terminal
    "wrench" -> R.drawable.wrench
    "zap" -> R.drawable.zap
    else -> R.drawable.layers
}

@Composable
private fun MarkIcon(mark: WidgetMark, step: Boolean) {
    val colours = MaterialTheme.colorScheme
    val (icon, says, tint) = when (mark) {
        WidgetMark.WORKING -> return Box(Modifier.size(18.dp), Alignment.Center) { Spinner() }
        WidgetMark.DONE -> Triple(R.drawable.circle_check, "Done", colours.secondary)
        WidgetMark.CURRENT -> Triple(R.drawable.circle_dot, "In hand", colours.onSurfaceVariant)
        WidgetMark.SKIPPED -> Triple(R.drawable.circle_minus, "Skipped", colours.onSurfaceVariant)
        WidgetMark.WARNING -> Triple(R.drawable.circle_alert, "Warning", colours.tertiary)
        WidgetMark.FAILED -> Triple(R.drawable.circle_x, "Failed", colours.error)
        WidgetMark.NOTHING -> if (step) Triple(R.drawable.circle, "To do", colours.onSurfaceVariant) else return
    }
    Icon(painterResource(icon), says, Modifier.size(18.dp).padding(1.dp), tint = tint)
}

private fun barColour(state: WidgetMark, colours: ColorScheme) = when (state) {
    WidgetMark.WARNING -> colours.tertiary
    WidgetMark.FAILED -> colours.error
    WidgetMark.SKIPPED -> colours.onSurfaceVariant
    else -> colours.primary
}

/** The widgets of the open chat but Plan, each a card that folds, and a way back to hidden ones.
 * `onDid`: what a press opens. */
@Composable
fun WidgetCards(app: App, thread: String, list: List<Widget>, online: Boolean, onDid: (WidgetDid) -> Unit) {
    val scope = rememberCoroutineScope()
    val web = LocalUriHandler.current
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    // What was pressed, and what the computer asks about it.
    var asks by remember { mutableStateOf<Triple<Widget, WidgetPress, WidgetDid.Ask>?>(null) }
    var ways by remember { mutableStateOf<Triple<Widget, WidgetPress, WidgetDid.Choose>?>(null) }
    var log by remember { mutableStateOf<WidgetDid.Log?>(null) }
    fun press(widget: Widget, its: WidgetPress, confirm: String?) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                when (val did = app.core.pressWidget(thread, widget.id, its.part, its.act, confirm)) {
                    is WidgetDid.Done -> {}
                    is WidgetDid.Ask -> asks = Triple(widget, its, did)
                    is WidgetDid.Choose -> if (did.ways.isEmpty()) error = did.text else ways = Triple(widget, its, did)
                    is WidgetDid.Log -> log = did
                    is WidgetDid.Web -> web.openUri(did.url)
                    else -> onDid(did)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = why(e)
            } finally {
                busy = false
            }
        }
    }
    val hidden = list.filter { it.hidden }
    Column(Modifier.padding(bottom = if (list.isEmpty()) 0.dp else 12.dp), Arrangement.spacedBy(8.dp)) {
        for (widget in list) if (!widget.hidden) key(widget.id) {
            WidgetCard(app, widget, online && !busy) { press(widget, it, null) }
        }
        if (hidden.isNotEmpty()) Box {
            var menu by remember { mutableStateOf(false) }
            TextButton({ menu = true }, contentPadding = PaddingValues(0.dp), enabled = online) {
                Text("${hidden.size} hidden", style = MaterialTheme.typography.bodySmall)
            }
            DropdownMenu(menu, { menu = false }) {
                for (widget in hidden) DropdownMenuItem({ Text("Show ${widget.title}") }, {
                    menu = false
                    app.core.hideWidget(widget.id, false)
                })
            }
        }
    }
    asks?.let { (widget, its, ask) ->
        AlertDialog(
            onDismissRequest = { asks = null },
            title = { Text(its.asks) },
            text = { Text(ask.text, Modifier.verticalScroll(rememberScrollState())) },
            confirmButton = {
                TextButton({
                    asks = null
                    press(widget, its, ask.confirm)
                }, enabled = online) { Text(its.asks) }
            },
            dismissButton = { TextButton({ asks = null }) { Text("Cancel") } },
        )
    }
    ways?.let { (widget, its, choose) ->
        AlertDialog(
            onDismissRequest = { ways = null },
            title = { Text(its.asks) },
            text = { Text(choose.text, Modifier.verticalScroll(rememberScrollState())) },
            confirmButton = {
                Column(horizontalAlignment = Alignment.End) {
                    for (way in choose.ways) TextButton({
                        ways = null
                        press(widget, its, way.confirm)
                    }, enabled = online) { Text(way.label) }
                    TextButton({ ways = null }) { Text("Cancel") }
                }
            },
        )
    }
    log?.let { its ->
        Full(its.name, { log = null }) {
            val lines = remember(its) { its.text.lines() }
            // What went wrong is at the end.
            LazyColumn(
                Modifier.fillMaxWidth(), rememberLazyListState((lines.size - 1).coerceAtLeast(0)), PaddingValues(16.dp),
            ) {
                items(lines) { Text(it, style = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)) }
            }
        }
    }
    if (error.isNotEmpty()) AlertDialog(
        onDismissRequest = { error = "" },
        text = { Text(error) },
        confirmButton = { TextButton({ error = "" }) { Text("OK") } },
    )
}

@Composable
private fun WidgetCard(app: App, widget: Widget, online: Boolean, onPress: (WidgetPress) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val ready = online && widget.off.isEmpty()
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), colours.surfaceContainerLow,
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column {
            Row(
                Modifier.fillMaxWidth().clickable(onClickLabel = if (widget.open) "Fold" else "Unfold") {
                    app.core.foldWidget(widget.id, widget.open)
                }.heightIn(min = 48.dp).padding(start = 12.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Icon(painterResource(widgetIcon(widget.icon)), null, Modifier.size(18.dp), tint = muted)
                Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        val does = widget.press?.takeIf { ready && it.disabled.isEmpty() }
                        Text(
                            widget.title, if (does != null) Modifier.weight(1f, false).clickable(role = Role.Button) { onPress(does) } else Modifier.weight(1f, false),
                            if (does != null) colours.primary else colours.onSurface, fontWeight = FontWeight.Medium, maxLines = 1,
                            overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
                        )
                        MarkIcon(widget.state, false)
                    }
                    if (widget.now.isNotEmpty()) Text(widget.now, color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    // Said outside its content, also when it is folded.
                    if (widget.by.isNotEmpty()) Text(widget.by, color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                if (widget.fact.isNotEmpty()) Text(widget.fact, color = muted, style = small, maxLines = 1)
                Box {
                    var menu by remember { mutableStateOf(false) }
                    IconButton({ menu = true }, enabled = online) {
                        Icon(painterResource(R.drawable.ellipsis_vertical), "More", Modifier.size(16.dp), tint = muted)
                    }
                    DropdownMenu(menu, { menu = false }) {
                        DropdownMenuItem({ Text("Hide") }, {
                            menu = false
                            app.core.hideWidget(widget.id, true)
                        })
                        if (widget.by.isNotEmpty()) DropdownMenuItem({ Text("Remove") }, {
                            menu = false
                            app.core.removeWidget(widget.id)
                        })
                    }
                }
            }
            if (widget.open) Column(Modifier.padding(start = 12.dp, end = 12.dp, bottom = 10.dp)) {
                for (line in widget.lines) key(line.key) { WidgetRow(app, widget, line, ready, onPress) }
                if (widget.more > 0u) TextButton({ app.core.turnWidget(widget.id, "*") }, contentPadding = PaddingValues(0.dp)) {
                    Text("${widget.more} more", style = small)
                }
                if (widget.off.isNotEmpty() && widget.lines.any { it.press != null }) Text(widget.off, color = muted, style = small)
            }
        }
    }
}

@Composable
private fun WidgetRow(app: App, widget: Widget, line: WidgetLine, ready: Boolean, onPress: (WidgetPress) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val body = MaterialTheme.typography.bodyMedium
    val small = MaterialTheme.typography.bodySmall
    val press = line.press
    val can = ready && press?.disabled.isNullOrEmpty()
    // With a press of its own, a pick is pressed at once.
    val pick = { value: String ->
        app.core.pickWidget(widget.id, line.id, value)
        if (press != null) onPress(press)
    }
    val button = @Composable { its: WidgetPress ->
        OutlinedButton({ onPress(its) }, enabled = can, contentPadding = PaddingValues(horizontal = 12.dp)) {
            Text(its.label, maxLines = 1, style = small)
        }
    }
    Column(Modifier.padding(start = 16.dp * line.depth.toInt().coerceAtMost(8))) {
        when (line.kind) {
            LineIs.TEXT -> Text(line.title, Modifier.padding(vertical = 4.dp), style = body)
            LineIs.UPDATE -> Text(
                if (line.note.isEmpty()) line.title else "${line.note}: ${line.title}", Modifier.padding(vertical = 4.dp), muted, style = body,
            )
            LineIs.NOTICE -> Row(Modifier.padding(vertical = 4.dp), Arrangement.spacedBy(12.dp)) {
                if (line.state == WidgetMark.NOTHING) Icon(painterResource(R.drawable.info), null, Modifier.size(18.dp), tint = muted)
                else MarkIcon(line.state, false)
                Text(line.title, Modifier.weight(1f), style = body)
            }
            LineIs.FACT -> Row(Modifier.padding(vertical = 4.dp), Arrangement.spacedBy(12.dp)) {
                Text(line.title, Modifier.weight(1f), muted, style = body)
                Text(line.note, Modifier.weight(1f), style = body)
                MarkIcon(line.state, false)
            }
            LineIs.GROUP -> Row(
                Modifier.fillMaxWidth().clickable(onClickLabel = if (line.open) "Fold" else "Unfold") {
                    app.core.turnWidget(widget.id, line.key)
                }.heightIn(min = 40.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Icon(painterResource(if (line.open) R.drawable.chevron_down else R.drawable.chevron_right), null, Modifier.size(18.dp), tint = muted)
                Text(line.title, Modifier.weight(1f), fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis, style = body)
                Text(line.note, color = muted, style = small, maxLines = 1)
            }
            LineIs.BUTTON -> press?.let {
                Column {
                    button(it)
                    if (line.note.isNotEmpty()) Text(line.note, color = muted, style = small)
                }
            }
            LineIs.PROGRESS -> Column(Modifier.padding(vertical = 4.dp), Arrangement.spacedBy(4.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(line.title, Modifier.weight(1f), style = body)
                    if (line.note.isNotEmpty()) Text(line.note, color = muted, style = small)
                }
                val fill = barColour(line.state, colours)
                val track = colours.outlineVariant
                val tick = colours.onSurface
                val share = line.share
                val mark = line.mark
                Canvas(Modifier.fillMaxWidth().height(8.dp)) {
                    val top = size.height / 8
                    val thick = size.height - 2 * top
                    val round = CornerRadius(thick / 2)
                    drawRoundRect(track, Offset(0f, top), Size(size.width, thick), round)
                    drawRoundRect(fill, Offset(0f, top), Size(size.width * share, thick), round)
                    if (mark != null) drawRect(tick, Offset((size.width - 2.dp.toPx()) * mark, 0f), Size(2.dp.toPx(), size.height))
                }
            }
            LineIs.COLUMNS -> Column(
                Modifier.padding(vertical = 4.dp).semantics { contentDescription = line.title },
            ) {
                Row(Modifier.fillMaxWidth().height(48.dp), Arrangement.spacedBy(2.dp), Alignment.Bottom) {
                    for (bar in line.bars) Box(
                        // One of nothing still shows that it is there.
                        Modifier.weight(1f).fillMaxHeight(bar.share.coerceAtLeast(0.02f))
                            .background(if (bar.state == WidgetMark.FAILED) colours.error else colours.primary),
                    )
                }
                Row(horizontalArrangement = Arrangement.SpaceBetween, modifier = Modifier.fillMaxWidth()) {
                    Text(line.note, color = muted, style = small)
                    Text(line.value, color = muted, style = small)
                }
            }
            LineIs.CHOICE -> Box {
                var menu by remember { mutableStateOf(false) }
                Row(
                    Modifier.fillMaxWidth().clickable(can && line.locked.isEmpty(), role = Role.DropdownList) { menu = true }
                        .heightIn(min = 44.dp),
                    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
                ) {
                    Text(line.title, Modifier.weight(1f), style = body)
                    Text(line.options.find { it.value == line.value }?.label ?: line.value, color = muted, style = small)
                    Icon(painterResource(R.drawable.chevron_down), null, Modifier.size(16.dp), tint = muted)
                }
                DropdownMenu(menu, { menu = false }) {
                    for (option in line.options) DropdownMenuItem({
                        Column {
                            Text(option.label, color = if (option.value == line.value) colours.primary else colours.onSurface)
                            if (option.note.isNotEmpty()) Text(option.note, color = muted, style = small)
                        }
                    }, {
                        menu = false
                        if (option.value != line.value) pick(option.value)
                    })
                }
            }
            LineIs.SWITCH -> Row(
                Modifier.fillMaxWidth().toggleable(line.value == "true", can && line.locked.isEmpty(), Role.Switch) {
                    pick(it.toString())
                }.heightIn(min = 44.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(line.title, style = body)
                    if (line.note.isNotEmpty()) Text(line.note, color = muted, style = small)
                }
                Switch(line.value == "true", null, enabled = can && line.locked.isEmpty())
            }
            LineIs.ROW, LineIs.STEP -> {
                val step = line.kind == LineIs.STEP
                val dim = step && (line.state == WidgetMark.NOTHING || line.state == WidgetMark.DONE || line.state == WidgetMark.SKIPPED)
                val whole = press?.takeIf { it.label.isEmpty() && can }
                Row(
                    (if (whole != null) Modifier.clickable(role = Role.Button) { onPress(whole) } else Modifier)
                        .fillMaxWidth().heightIn(min = if (whole != null) 44.dp else 30.dp),
                    Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
                ) {
                    MarkIcon(line.state, step)
                    Text(
                        line.title, Modifier.weight(1f), if (dim) muted else colours.onSurface, maxLines = 2,
                        overflow = TextOverflow.Ellipsis, style = body,
                    )
                    if (line.note.isNotEmpty()) Text(
                        line.note, Modifier.weight(.5f, false), muted, maxLines = 1, overflow = TextOverflow.Ellipsis, style = small,
                    )
                    if (press != null && press.label.isNotEmpty()) button(press)
                }
            }
        }
        if (line.locked.isNotEmpty()) Text(line.locked, color = muted, style = small)
        // Why it cannot be pressed, else what it brings. Of a choice or a switch it is said already.
        if (press != null && press.disabled != line.locked) press.disabled.ifEmpty { press.warning }.let {
            if (it.isNotEmpty()) Text(it, color = if (press.disabled.isEmpty()) colours.tertiary else muted, style = small)
        }
    }
}
