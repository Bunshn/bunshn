package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.Ask
import uniffi.bunshn_mobile_core.Branch
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Doc
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.LineIs
import uniffi.bunshn_mobile_core.LineMark
import uniffi.bunshn_mobile_core.Spot
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Widget
import uniffi.bunshn_mobile_core.WidgetDid
import uniffi.bunshn_mobile_core.WidgetMark
import uniffi.bunshn_mobile_core.WorkRow
import uniffi.bunshn_mobile_core.Worker
import uniffi.bunshn_mobile_core.WorkerKind
import uniffi.bunshn_mobile_core.WorkerState
import uniffi.bunshn_mobile_core.WorkingLine
import uniffi.bunshn_mobile_core.timeSince

fun WorkerKind.icon() = when (this) {
    WorkerKind.SUB_THREAD -> R.drawable.split
    WorkerKind.HELPER -> R.drawable.bot
    WorkerKind.COMMAND -> R.drawable.terminal
}

fun Branch.icon() = when (this) {
    Branch.SUB_THREAD -> R.drawable.split
    Branch.FORK -> R.drawable.git_fork
    Branch.SIDE -> R.drawable.message_circle
}

fun WorkerState.failed() = this == WorkerState.FAILED

private fun WorkerState.over() = when (this) {
    WorkerState.DONE, WorkerState.FAILED, WorkerState.STOPPED, WorkerState.ENDED -> true
    WorkerState.WORKING, WorkerState.NEEDS_YOU, WorkerState.BELOW -> false
}

@Composable
fun StateMark(state: WorkerState, asking: UInt, fresh: Boolean = true) = Box(Modifier.size(18.dp), Alignment.Center) {
    val colours = MaterialTheme.colorScheme
    val mark = @Composable { icon: Int, what: String, tint: Color ->
        Icon(painterResource(icon), what, Modifier.size(17.dp), tint = tint)
    }
    when (state) {
        WorkerState.WORKING -> Spinner()
        WorkerState.NEEDS_YOU -> Dot()
        WorkerState.BELOW -> Ring(asking, false)
        WorkerState.DONE -> mark(R.drawable.circle_check, "Done", if (fresh) colours.secondary else colours.onSurfaceVariant)
        WorkerState.FAILED -> mark(R.drawable.circle_x, "Failed", colours.error)
        WorkerState.STOPPED -> mark(R.drawable.circle_stop, "Stopped", colours.onSurfaceVariant)
        WorkerState.ENDED -> mark(R.drawable.circle, "Ended", colours.onSurfaceVariant)
    }
}

/** How long it has run, or since when it is over. */
@Composable
fun ranFor(worker: Worker): String {
    val since = worker.since
    val time by produceState(worker.time, worker) {
        value = worker.time
        while (since != null) {
            delay(1000)
            value = timeSince(since)
        }
    }
    return worker.ago?.let { since(it) } ?: time
}

/** A worker in two lines: its kind on the left, how it stands on the right. */
@Composable
private fun WorkerLine(worker: Worker, modifier: Modifier = Modifier) = Row(modifier, Arrangement.spacedBy(12.dp)) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Icon(
        painterResource(worker.kind.icon()), null, Modifier.padding(top = 2.dp).size(18.dp),
        tint = if (worker.state.over()) muted else colours.onSurface,
    )
    Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            val thread = worker.kind == WorkerKind.SUB_THREAD
            Text(
                worker.title, Modifier.weight(1f),
                fontWeight = if (!thread || !worker.state.over()) FontWeight.Medium else if (worker.unread) FontWeight.Bold else FontWeight.Normal,
                fontFamily = if (worker.kind == WorkerKind.COMMAND) LocalCodeFont.current else null,
                maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
            )
            val says = ranFor(worker)
            if (says.isNotEmpty()) Text(says, color = muted, style = small, maxLines = 1)
            StateMark(worker.state, worker.asking, !thread || worker.unread)
        }
        Text(
            buildAnnotatedString {
                withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append(worker.about) }
                if (worker.line.isNotEmpty()) withStyle(
                    if (worker.state == WorkerState.FAILED) SpanStyle(colours.error) else SpanStyle(),
                ) { append(" · ${worker.line}") }
            },
            color = muted, maxLines = 1, overflow = TextOverflow.Ellipsis, style = small,
        )
    }
}

/** Under a row: a thread further down that waits for the user. */
@Composable
private fun Below(app: App, thread: String, who: String, modifier: Modifier = Modifier) = Row(
    modifier.fillMaxWidth().clickable(onClickLabel = "Answer", role = Role.Button) { app.core.showAsk(thread) }.heightIn(min = 48.dp),
    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
) {
    val colours = MaterialTheme.colorScheme
    Dot()
    Text(buildAnnotatedString {
        withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append(who) }
        withStyle(SpanStyle(colours.onSurfaceVariant)) { append(" needs you") }
    }, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
    Text("Answer", color = colours.primary, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyMedium)
}

/** Workers that were started one after another, in one frame. A tap opens one. */
@Composable
fun WorkerBlock(app: App, rows: List<Worker>, online: Boolean, away: String, onDoc: (Doc) -> Unit, onOpen: (Worker) -> Unit) {
    rows.singleOrNull()?.let { its ->
        val ask = its.ask
        if (ask != null && ask.questions.isNotEmpty()) return Asking(app, its, ask, online, away, onDoc, onOpen)
    }
    val colours = MaterialTheme.colorScheme
    var all by rememberSaveable { mutableStateOf(false) }
    val older = rows.count { it.folds }
    Surface(Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), border = BorderStroke(1.dp, colours.outlineVariant)) {
        Column {
            if (older > 0) Row(
                Modifier.fillMaxWidth().clickable { all = !all }.heightIn(min = 40.dp).padding(horizontal = 12.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Icon(
                    painterResource(if (all) R.drawable.chevron_down else R.drawable.chevron_right), if (all) "Fold" else "Show them",
                    Modifier.size(18.dp), tint = colours.onSurfaceVariant,
                )
                Text(
                    if (all) "$older finished" else "$older more finished", color = colours.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            rows.filter { all || !it.folds }.forEachIndexed { i, worker ->
                key(worker.key) {
                    if (i > 0 || older > 0) HorizontalDivider(Modifier.padding(start = 42.dp), color = colours.outlineVariant)
                    Column(Modifier.clickable(role = Role.Button) { onOpen(worker) }.padding(12.dp, 10.dp)) {
                        WorkerLine(worker)
                        val under = Modifier.padding(start = 30.dp, top = 6.dp)
                        if (worker.question.isNotEmpty()) Question(worker.question, under)
                        worker.doc?.let { DocLine(it, away, under, onDoc) }
                        worker.ask?.let { AskBox(app, it, online, under) }
                        if (worker.asking > 0u) Below(app, worker.id, worker.below, Modifier.padding(start = 30.dp))
                    }
                }
            }
        }
    }
}

/** A sub-thread that asks: what it says and shows, and its questions, to be answered right here. */
@Composable
private fun Asking(
    app: App, worker: Worker, ask: Ask, online: Boolean, away: String, onDoc: (Doc) -> Unit, onOpen: (Worker) -> Unit,
) {
    val colours = MaterialTheme.colorScheme
    Surface(Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), border = BorderStroke(1.dp, colours.tertiary)) {
        Column {
            Column(Modifier.clickable(onClickLabel = "Open the thread", role = Role.Button) { onOpen(worker) }.padding(12.dp, 10.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Icon(painterResource(worker.kind.icon()), null, Modifier.padding(top = 2.dp).size(18.dp))
                    Column(Modifier.weight(1f), Arrangement.spacedBy(2.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                            CardTitle(worker.title, true, Modifier.weight(1f))
                            val time = worker.ago?.let { since(it) } ?: ""
                            if (time.isNotEmpty()) Text(time, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
                            StateMark(worker.state, worker.asking)
                        }
                        CardLine(worker.about, worker.line, strong = true, failed = false)
                    }
                }
                worker.doc?.let { DocLine(it, away, Modifier.padding(start = 30.dp, top = 8.dp), onDoc) }
            }
            HorizontalDivider(color = colours.outlineVariant)
            Column(Modifier.padding(14.dp, 10.dp)) { Answers(app, ask, online && rested(app)) }
            if (worker.asking > 0u) Below(app, worker.id, worker.below, Modifier.padding(horizontal = 14.dp))
        }
    }
}

/** What a finished reply ends with. One of more than three lines loses its start, never its end. */
@Composable
fun Question(text: String, modifier: Modifier) {
    var from by remember(text) { mutableIntStateOf(0) }
    Text(
        if (from == 0) text else "…" + text.substring(from), modifier, style = MaterialTheme.typography.bodyMedium, maxLines = 3,
        onTextLayout = {
            val next = text.indexOf(' ', from + 1)
            if (it.hasVisualOverflow && next > 0) from = next + 1
        },
    )
}

/** A fork or a side chat: one plain line, as neither is work of this chat. */
@Composable
fun BesideLine(app: App, item: Item.Beside, online: Boolean) = Column {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button) { app.open(item.threadId) }.heightIn(min = 32.dp),
        Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
    ) {
        Icon(painterResource(item.`is`.icon()), null, Modifier.size(16.dp), tint = muted)
        Text(
            "${if (item.`is` == Branch.SIDE) "Side chat" else "Fork"} · ${item.title}", Modifier.weight(1f, fill = false),
            color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        when {
            item.status == Status.NEEDS_YOU -> Dot()
            item.asking > 0u -> Ring(item.asking, false)
            item.status == Status.WORKING -> Spinner()
        }
    }
    item.ask?.let { AskBox(app, it, online) }
    if (item.asking > 0u) Below(app, item.threadId, item.below)
}

/** Above the message box: what the chat does now and what works below it, and under that the plan.
 * With `asked` a request has its own row there, and the plan gives way. */
@Composable
fun WorkingBar(app: App, chat: Chat, version: Int, asked: Boolean, onRequest: () -> Unit, onWork: () -> Unit, onOpen: (Worker) -> Unit) = key(chat.key) {
    val core = app.core
    var folded by remember { mutableIntStateOf(0) }
    val line by produceState(core.workingLine(), version, folded) {
        value = core.workingLine()
        while (value != null) {
            delay(1000)
            value = core.workingLine()
        }
    }
    val now = line
    val plan = chat.plan.takeIf { !asked }
    val colours = MaterialTheme.colorScheme
    val waits = now?.mark == LineMark.NEEDS_YOU
    if (now != null || plan != null) Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp),
        border = BorderStroke(1.dp, if (waits) colours.tertiary else colours.outlineVariant),
    ) {
        Column {
            now?.let {
                val fold: () -> Unit = {
                    core.foldWork()
                    folded++
                }
                it.room?.let { room ->
                    Lines(it.rows, room.toInt(), onOpen)
                    HorizontalDivider(color = colours.outlineVariant)
                }
                val opens = when {
                    waits -> onRequest
                    it.folds -> fold
                    it.below.isNotEmpty() || it.mark == LineMark.WAITS -> onWork
                    else -> null
                }
                Now(it, opens, fold, onWork)
            }
            if (now != null && plan != null) HorizontalDivider(Modifier.padding(start = 42.dp), color = colours.outlineVariant)
            if (plan != null) Plan(app, plan)
        }
    }
}

/** What works below, a line each, with room for so many: it keeps that while some end, or the chat would move. */
@Composable
private fun Lines(rows: List<WorkRow>, room: Int, onOpen: (Worker) -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    // The keyboard takes its part of the window.
    val free = with(LocalDensity.current) {
        (LocalWindowInfo.current.containerSize.height - WindowInsets.ime.getBottom(this)).toDp()
    }
    Column(Modifier.fillMaxWidth().height(minOf(LINE * room, free * 0.3f)).verticalScroll(rememberScrollState())) {
        for (row in rows) key(row.worker.key) {
            val worker = row.worker
            Row(
                Modifier.fillMaxWidth().clickable(role = Role.Button) { onOpen(worker) }.height(LINE)
                    .padding(start = 12.dp + 20.dp * row.depth.toInt().coerceAtMost(4), end = 12.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Icon(painterResource(worker.kind.icon()), null, Modifier.size(18.dp))
                Row(Modifier.weight(1f), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                    Text(
                        worker.title, fontWeight = FontWeight.Medium,
                        fontFamily = if (worker.kind == WorkerKind.COMMAND) LocalCodeFont.current else null,
                        maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
                    )
                    if (worker.line.isNotEmpty()) Text(
                        worker.line, Modifier.weight(1f), muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                }
                if (worker.time.isNotEmpty()) Text(worker.time, color = muted, style = small, maxLines = 1)
                StateMark(worker.state, worker.asking)
            }
        }
    }
}

private val LINE = 40.dp

/** `onFold` is for the chevron, `onWork` for the button at the end; both only if something works below. */
@Composable
private fun Now(line: WorkingLine, onOpen: (() -> Unit)?, onFold: () -> Unit, onWork: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val body = MaterialTheme.typography.bodyMedium
    val small = MaterialTheme.typography.bodySmall
    val open = line.room != null
    val what = when {
        line.mark == LineMark.NEEDS_YOU -> "Show the request"
        open -> "Hide the work"
        else -> "Show the work"
    }
    Row(
        Modifier.fillMaxWidth().then(if (onOpen != null) Modifier.clickable(onClickLabel = what, onClick = onOpen) else Modifier)
            .padding(12.dp, if (line.folds) 0.dp else 9.dp),
        Arrangement.spacedBy(12.dp), if (line.below.isEmpty()) Alignment.CenterVertically else Alignment.Top,
    ) {
        Box(Modifier.size(18.dp, 20.dp), Alignment.Center) {
            when (line.mark) {
                LineMark.WORKS -> Spinner()
                LineMark.NEEDS_YOU -> Dot()
                LineMark.LIMIT -> Icon(painterResource(R.drawable.clock), null, Modifier.size(17.dp), tint = muted)
                LineMark.WAITS -> Icon(painterResource(R.drawable.hourglass), null, Modifier.size(17.dp), tint = muted)
            }
        }
        Column(Modifier.weight(1f), Arrangement.spacedBy(3.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(line.lead, fontWeight = FontWeight.Medium, style = body, maxLines = 1)
                Text(
                    line.what, Modifier.weight(1f), if (line.code) colours.onSurface else muted, style = if (line.code) small else body,
                    fontFamily = if (line.code) LocalCodeFont.current else null, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (line.allowed.isNotEmpty()) Icon(painterResource(R.drawable.shield_check), "You allowed ${line.allowed}", Modifier.size(16.dp), tint = muted)
                if (line.time.isNotEmpty()) Text(line.time, color = muted, style = small, maxLines = 1)
            }
            if (line.below.isNotEmpty()) Row(verticalAlignment = Alignment.CenterVertically) {
                Row(Modifier.weight(1f), Arrangement.spacedBy(12.dp)) {
                    for (its in line.below) Row(horizontalArrangement = Arrangement.spacedBy(5.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(painterResource(its.kind.icon()), null, Modifier.size(14.dp), tint = muted)
                        Text(its.text, color = muted, style = small, maxLines = 1)
                    }
                }
            }
        }
        if (line.folds) Row(Modifier.align(Alignment.CenterVertically)) {
            val button = @Composable { icon: Int, says: String, onClick: () -> Unit ->
                Box(Modifier.size(48.dp).clickable(onClickLabel = says, role = Role.Button, onClick = onClick), Alignment.Center) {
                    Icon(painterResource(icon), says, Modifier.size(17.dp), tint = muted)
                }
            }
            button(if (open) R.drawable.chevron_down else R.drawable.chevron_up, if (open) "Fold" else "Unfold", onFold)
            button(R.drawable.list_tree, "All work", onWork)
        }
    }
}

/** The step in hand of the agent's plan. A tap shows all of them. */
@Composable
private fun Plan(app: App, plan: Widget) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val body = MaterialTheme.typography.bodyMedium
    Column(
        Modifier.fillMaxWidth().clickable(onClickLabel = if (plan.open) "Show less" else "Show all") { app.core.foldWidget(plan.id, plan.open) }
            .padding(12.dp, 8.dp).then(if (plan.open) Modifier.heightIn(max = 260.dp).verticalScroll(rememberScrollState()) else Modifier),
        Arrangement.spacedBy(6.dp),
    ) {
        val line = @Composable { icon: Int, name: String, text: String, on: Boolean, count: String ->
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(icon), null, Modifier.size(18.dp).padding(1.dp), tint = muted)
                Text(
                    buildAnnotatedString {
                        if (name.isNotEmpty()) withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append("$name  ") }
                        append(text)
                    },
                    Modifier.weight(1f), if (on) colours.onSurface else muted, style = body, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (count.isNotEmpty()) Text(count, color = muted, style = MaterialTheme.typography.bodySmall)
            }
        }
        line(widgetIcon(plan.icon), plan.title, plan.now, false, plan.fact)
        for (step in plan.lines) {
            // What a later computer may add to it.
            if (step.kind != LineIs.STEP) {
                Text(step.title, color = muted, style = body)
                continue
            }
            val icon = when (step.state) {
                WidgetMark.DONE -> R.drawable.circle_check
                WidgetMark.CURRENT -> R.drawable.circle_dot
                else -> R.drawable.circle
            }
            line(icon, "", step.title, step.state == WidgetMark.CURRENT, "")
        }
        if (plan.more > 0u) TextButton({ app.core.turnWidget(plan.id, "*") }, contentPadding = PaddingValues(0.dp)) {
            Text("${plan.more} more", style = MaterialTheme.typography.bodySmall)
        }
    }
}

/** The widgets of the open chat. */
@Composable
fun Session(app: App, chat: Chat, desk: Desk, version: Int, online: Boolean) {
    // What a widget opens: the memory of a project, at a note or at none (0).
    var memory by rememberSaveable { mutableStateOf<String?>(null) }
    var note by rememberSaveable { mutableStateOf(0L) }
    var step by rememberSaveable { mutableStateOf<String?>(null) }
    val widgets by produceState(app.core.widgets(), version) {
        value = app.core.widgets()
        // Their times are in minutes.
        while (value.isNotEmpty()) {
            delay(30_000)
            value = app.core.widgets()
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        WidgetCards(app, chat.threadId, widgets, online) {
            when (it) {
                is WidgetDid.Place -> when (val spot = it.spot) {
                    is Spot.File -> Peek.at(spot.path, spot.line?.toInt())
                    is Spot.Change -> desk.changes(spot.turnId, spot.title, spot.path)
                    is Spot.Page -> desk.scratchpad(spot.id)
                    is Spot.Command -> desk.commands(spot.run.toLong())
                }
                is WidgetDid.Thread -> app.open(it.id)
                is WidgetDid.Changes -> desk.changes()
                is WidgetDid.Commit -> desk.changes(file = COMMIT)
                is WidgetDid.Commands -> desk.commands()
                is WidgetDid.Scratchpad -> desk.scratchpad()
                is WidgetDid.Helper -> if (!it.opens) step = it.id else app.openHelper(chat.threadId, it.id)
                is WidgetDid.Memory -> {
                    memory = it.project
                    note = it.note ?: 0L
                }
                is WidgetDid.Automations -> desk.open(Tool.AUTOMATIONS)
                else -> {}
            }
        }
        if (widgets.isEmpty()) Text("No cards", color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    step?.let { StepSheet(app, it, version, online) { step = null } }
    memory?.let { project ->
        Dialog({ memory = null }, DialogProperties(usePlatformDefaultWidth = false)) {
            MemoryScreen(app, version, { memory = null }, project, note.takeIf { it != 0L }) {
                memory = null
                app.open(it)
            }
        }
    }
}

/** Everything that works below the open chat, each under the thread it works for, and what did. */
@Composable
fun SubThreads(app: App, desk: Desk, version: Int, online: Boolean) {
    var step by rememberSaveable { mutableStateOf<String?>(null) }
    val open = { worker: Worker ->
        when (worker.kind) {
            WorkerKind.SUB_THREAD -> app.open(worker.id)
            WorkerKind.HELPER -> if (!worker.opens) step = worker.id else app.openHelper(worker.under, worker.id)
            WorkerKind.COMMAND -> desk.commands(worker.id.toLong())
        }
    }
    var more by rememberSaveable { mutableIntStateOf(0) }
    val list by produceState(app.core.work(more.toUInt()), version, more) {
        value = app.core.work(more.toUInt())
        // The last line of a command is no news for the rest of the app.
        while (value.going > 0u) {
            delay(1000)
            value = app.core.work(more.toUInt())
        }
    }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Text(list.headline.ifEmpty { "Nothing works below this chat yet. Sub-threads show here." }, Modifier.padding(vertical = 8.dp), muted, style = small)
        list.rows.forEachIndexed { i, row ->
            key(row.worker.key) {
                if (i == list.going.toInt()) {
                    if (i > 0) HorizontalDivider(Modifier.padding(vertical = 8.dp), color = MaterialTheme.colorScheme.outlineVariant)
                    Text("Finished", Modifier.padding(vertical = 4.dp), color = muted, fontWeight = FontWeight.Medium, style = small)
                }
                Row(Modifier.height(IntrinsicSize.Min)) {
                    repeat(row.depth.toInt().coerceAtMost(6)) {
                        Box(Modifier.width(24.dp).fillMaxHeight().padding(start = 9.dp)) {
                            VerticalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                        }
                    }
                    WorkerLine(row.worker, Modifier.weight(1f).clickable(role = Role.Button) { open(row.worker) }.padding(vertical = 9.dp))
                }
            }
        }
        // Each row is drawn, on screen or not.
        if (list.more > 0u) TextButton({ more += 200 }, contentPadding = PaddingValues(0.dp)) {
            Text("${list.more} more finished", style = small)
        }
    }
    step?.let { StepSheet(app, it, version, online) { step = null } }
}
