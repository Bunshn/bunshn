package dev.bunshn.mobile

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.LinePart

/** The icon of a step, by the name that the core has for it. */
private fun stepIcon(name: String) = when (name) {
    "ban" -> R.drawable.ban
    "book-open" -> R.drawable.book_open
    "bot" -> R.drawable.bot
    "brain" -> R.drawable.brain
    "circle-x" -> R.drawable.circle_x
    "code" -> R.drawable.code
    "eye" -> R.drawable.eye
    "file-pen" -> R.drawable.file_pen
    "file-text" -> R.drawable.file_text
    "globe" -> R.drawable.globe
    "hourglass" -> R.drawable.hourglass
    "list-checks" -> R.drawable.list_checks
    "sparkles" -> R.drawable.sparkles
    "list-tree" -> R.drawable.list_tree
    "message-circle-question-mark" -> R.drawable.message_circle_question_mark
    "notebook-pen" -> R.drawable.notebook_pen
    "search" -> R.drawable.search
    "split" -> R.drawable.split
    "square" -> R.drawable.circle_stop
    "terminal" -> R.drawable.terminal
    "trash" -> R.drawable.trash
    else -> R.drawable.wrench
}

/** The room above an item: what was done for a text belongs to it, and the steps are one list. */
fun gap(item: Item): Dp = when (item) {
    is Item.Step -> 0.dp
    is Item.ReportBody -> 0.dp
    is Item.Line -> if (item.under) 0.dp else 8.dp
    else -> 12.dp
}

/** An arrow comes right after its words. */
@Composable
private fun Arrow(open: Boolean, tint: Color) = Icon(
    painterResource(if (open) R.drawable.chevron_down else R.drawable.chevron_right), null, Modifier.size(16.dp), tint = tint,
)

/** "Worked for 6m 12s": a tap opens the turn. */
@Composable
fun TurnHead(turn: Item.Turn, onFold: (Boolean) -> Unit) = Column {
    val colours = MaterialTheme.colorScheme
    val tint = if (turn.bad) colours.error else colours.onSurfaceVariant
    val body = MaterialTheme.typography.bodyMedium
    Row(
        Modifier.clickable(turn.folds, if (turn.open) "Fold" else "Show the work", Role.Button) { onFold(!turn.open) }
            .heightIn(min = 36.dp).padding(end = 12.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        if (turn.bad) Icon(painterResource(R.drawable.circle_x), null, Modifier.size(16.dp), tint = tint)
        Text(turn.text, color = tint, fontWeight = FontWeight.Medium, style = body)
        if (turn.folds) Arrow(turn.open, tint)
    }
    if (turn.why.isNotEmpty()) Text(turn.why, color = colours.error, style = body)
}

/** What was done, in one line that never wraps: a tap opens it to its steps. */
@Composable
fun WorkLine(line: Item.Line, onFold: (Boolean) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val mono = small.copy(fontFamily = LocalCodeFont.current)
    val on = if (line.open) colours.onSurface else muted
    Layout(
        {
            for (part in line.parts) {
                val tint = if (part.bad) colours.error else muted
                Icon(painterResource(stepIcon(part.icon)), null, Modifier.padding(end = 5.dp).size(16.dp), tint = tint)
                Text(
                    if (part.more.isEmpty()) part.name else "${part.name},", color = if (part.bad) tint else on,
                    style = if (part.code) mono else small, maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis,
                )
                Rest(part, on)
            }
            Arrow(line.open, muted)
        },
        Modifier.clickable(onClickLabel = if (line.open) "Fold" else "Show the steps", role = Role.Button) { onFold(!line.open) }
            .heightIn(min = 36.dp),
    ) { all, limits ->
        val free = Constraints()
        val arrow = all.last().measure(free)
        val parts = all.dropLast(1).chunked(3)
        val icons = parts.map { it[0].measure(free) }
        val rests = parts.map { it[2].measure(free) }
        val between = 12.dp.roundToPx()
        val beside = 6.dp.roundToPx()
        val taken = icons.sumOf { it.width } + rests.sumOf { it.width } + between * (parts.size - 1) + beside + arrow.width
        val wants = parts.map { it[1].maxIntrinsicWidth(Constraints.Infinity) }
        val widths = shortened(wants, line.parts.map { it.bad }, limits.maxWidth - taken, 24.dp.roundToPx())
        val names = parts.mapIndexed { i, its -> its[1].measure(Constraints(maxWidth = widths[i])) }
        val height = maxOf(limits.minHeight, names.maxOf { it.height })
        val width = (taken + names.sumOf { it.width }).coerceIn(limits.minWidth, limits.maxWidth)
        layout(width, height) {
            var x = 0
            for (i in parts.indices) {
                if (i > 0) x += between
                for (its in listOf(icons[i], names[i], rests[i])) {
                    its.placeRelative(x, (height - its.height) / 2)
                    x += its.width
                }
            }
            arrow.placeRelative(x + beside, (height - arrow.height) / 2)
        }
    }
}

/** ", 2 more +52 −3", after the name. */
@Composable
private fun Rest(part: LinePart, colour: Color) = Row {
    val small = MaterialTheme.typography.bodySmall
    if (part.more.isNotEmpty()) Text(part.more, Modifier.padding(start = 5.dp), color = colour, style = small, maxLines = 1)
    Lines(part.plus, part.minus, Modifier.padding(start = 6.dp))
}

/** "+52 −3". */
@Composable
private fun Lines(plus: String, minus: String, modifier: Modifier = Modifier) {
    val mono = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
    if (plus.isNotEmpty()) Text(plus, modifier, color = MaterialTheme.colorScheme.secondary, style = mono, maxLines = 1)
    if (minus.isNotEmpty()) Text(minus, modifier, color = MaterialTheme.colorScheme.error, style = mono, maxLines = 1)
}

/** The widths of names that want so much and have `room` together: the widest gives first, and what is
 * `bad` only once the others are at their `least`. */
private fun shortened(wants: List<Int>, bad: List<Boolean>, room: Int, least: Int): List<Int> {
    val out = wants.toMutableList()
    for (kind in listOf(false, true)) {
        val its = out.indices.filter { bad[it] == kind }
        while (out.sum() > room) {
            val widest = its.maxOfOrNull { out[it] } ?: break
            if (widest <= least) break
            val wide = its.filter { out[it] == widest }
            val next = maxOf(its.map { out[it] }.filter { it < widest }.maxOrNull() ?: least, least)
            val each = (out.sum() - room + wide.size - 1) / wide.size
            for (i in wide) out[i] = maxOf(next, widest - each)
        }
    }
    return out
}

/** A step or thought of an opened line. A tap on a step shows what went in and came back, on a
 * thought its text. */
@Composable
fun StepRow(step: Item.Step, onOpen: (String) -> Unit) {
    var open by rememberSaveable { mutableStateOf(false) }
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val rule = colours.outlineVariant
    val tap = when {
        step.id.isNotEmpty() -> Modifier.clickable(onClickLabel = "Show input and output") { onOpen(step.id) }
        step.text.isNotEmpty() -> Modifier.clickable(onClickLabel = if (open) "Fold" else "Show the reasoning") { open = !open }
        else -> Modifier
    }
    Column(
        Modifier.fillMaxWidth().drawBehind {
            val x = 8.dp.toPx()
            drawLine(rule, Offset(x, 0f), Offset(x, size.height), 1.5.dp.toPx())
        }.padding(start = 22.dp),
    ) {
        Row(tap.fillMaxWidth().heightIn(min = 40.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
            val tint = if (step.bad) colours.error else muted
            Icon(painterResource(stepIcon(step.icon)), null, Modifier.size(16.dp), tint = tint)
            Text(
                buildAnnotatedString {
                    append(step.name)
                    if (step.scope.isNotEmpty()) withStyle(SpanStyle(muted)) { append("  ${step.scope}") }
                },
                Modifier.weight(1f), if (step.bad) colours.error else if (step.text.isEmpty()) colours.onSurface else muted,
                fontFamily = if (step.code) LocalCodeFont.current else null, maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                style = small,
            )
            if (step.allowed) Icon(painterResource(R.drawable.shield_check), "You allowed it", Modifier.size(16.dp), tint = muted)
            Lines(step.plus, step.minus)
            for (its in listOf(step.exit, step.time)) if (its.isNotEmpty()) Text(its, color = tint, style = small, maxLines = 1)
        }
        if (open) Text(step.text, Modifier.padding(start = 24.dp, bottom = 8.dp), color = muted, style = small)
    }
}

/** A question the user has answered. A tap shows the answers, where the agent's harness said them. */
@Composable
fun AnsweredLine(item: Item.Answered, onOpen: (String) -> Unit) = Row(
    Modifier.fillMaxWidth().clickable(item.step.isNotEmpty(), "Show the answers") { onOpen(item.step) }.heightIn(min = 36.dp),
    Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
) {
    val colours = MaterialTheme.colorScheme
    Icon(
        painterResource(if (item.yes) R.drawable.circle_check else R.drawable.circle_x), if (item.yes) "Answered" else "Declined",
        Modifier.size(16.dp), tint = if (item.yes) colours.secondary else colours.error,
    )
    Text(
        item.question, color = colours.onSurfaceVariant, maxLines = 2, overflow = TextOverflow.Ellipsis,
        style = MaterialTheme.typography.bodyMedium,
    )
}
