package dev.bunshn.mobile

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextIndent
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Change
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.DiffKind
import uniffi.bunshn_mobile_core.DiffRow
import uniffi.bunshn_mobile_core.FileChange
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.Scope
import uniffi.bunshn_mobile_core.StepKind
import uniffi.bunshn_mobile_core.StepLine
import uniffi.bunshn_mobile_core.StepView
import uniffi.bunshn_mobile_core.paintCode

/** "+12 −3". */
@Composable
fun Counts(additions: UInt, deletions: UInt) {
    val style = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (additions > 0u) Text("+$additions", color = MaterialTheme.colorScheme.secondary, style = style, maxLines = 1)
        if (deletions > 0u) Text("−$deletions", color = MaterialTheme.colorScheme.error, style = style, maxLines = 1)
    }
}

/** What a turn did to the files, under its reply. `away`: the computer that has them, if it cannot be asked. */
@Composable
fun ChangedRow(item: Item.Changed, away: String, onOpen: () -> Unit) = Column {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Frame(Modifier.fillMaxWidth(), onOpen.takeIf { away.isEmpty() }) { Row(
        Modifier.heightIn(min = 44.dp).padding(horizontal = 12.dp, vertical = 8.dp),
        Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
    ) {
        Icon(painterResource(R.drawable.file_diff), null, Modifier.size(16.dp), tint = muted)
        Text(
            if (item.files == 1u) "Changed 1 file" else "Changed ${item.files} files", Modifier.weight(1f),
            style = MaterialTheme.typography.bodyMedium,
        )
        Counts(item.additions, item.deletions)
        if (away.isEmpty()) Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = muted)
    } }
    if (away.isNotEmpty()) Text(
        "Opens when $away is back", Modifier.padding(start = 38.dp, top = 6.dp), color = muted,
        style = MaterialTheme.typography.bodySmall,
    )
}

/**
 * The files that a turn changed, or, with `turn` "", those of the thread and its repository, and what
 * git can do with them. Each opens to its lines, which wrap: a phone shows about 45 characters, so
 * with a sideways scroll most lines would have to be dragged to be read, and the list already scrolls
 * the other way. It begins at `file`, if there is one. `onLost` says what no longer happens as this was closed.
 */
@Composable
fun Changes(
    app: App, chat: Chat, turn: String, title: String, file: String?, online: Boolean, version: Int, onLost: (String) -> Unit, onClose: () -> Unit,
) =
    Full(title, onClose) {
        if (turn.isNotEmpty()) {
            FileList(app, Scope.Turn(turn), online, 0, file)
            return@Full
        }
        val id = chat.threadId
        val scope = rememberCoroutineScope()
        val work = remember { Work(scope) }
        val repo = remember(version) { app.core.repo() }
        // The computer has said if there is a repository.
        var asked by remember { mutableStateOf(false) }
        var error by remember { mutableStateOf("") }
        var seen by rememberSaveable { mutableStateOf(if (chat.changes > 0u) Seen.THREAD else Seen.UNCOMMITTED) }
        var sheet by rememberSaveable { mutableStateOf("") }
        val read = suspend {
            try {
                if (!app.core.readGit(id)) seen = Seen.THREAD
                error = ""
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = why(e)
            }
            asked = true
        }
        // After a time without connection it says what became of a commit or a push.
        LaunchedEffect(online) { if (online) read() }
        // What was changed by hand is only known once it is asked for again.
        LaunchedEffect(sheet) { if (online && sheet == "commit") read() }
        // Its checks, only while this is on screen.
        var pushes by remember { mutableIntStateOf(0) }
        val life = LocalLifecycleOwner.current
        val pr = repo?.pr?.url
        LaunchedEffect(online, pr, pushes) {
            if (!online || pr == null) return@LaunchedEffect
            var pushed = pushes > 0
            life.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    val next = app.core.readPull(id, pushed)
                    pushed = false
                    if (next == 0u) break
                    delay(next.toLong() * 1000)
                }
            }
        }
        val push = suspend {
            app.core.push(id)
            pushes++
        }
        val message = rememberSaveable { mutableStateOf("") }
        val sheets = { which: String ->
            work.clear()
            sheet = which
        }
        Column(Modifier.fillMaxSize()) {
            if (repo != null) SeenChips(seen) { seen = it }
            if (online && error.isNotEmpty()) Box(Modifier.padding(horizontal = 14.dp, vertical = 6.dp)) { ErrorNote(error) }
            Box(Modifier.weight(1f)) {
                // Another turn that ends adds to those of the thread.
                val stamp = listOf(chat.changes.toInt(), if (seen == Seen.THREAD) 0 else repo?.version?.toInt()).hashCode()
                if (asked || !online) key(seen) {
                    FileList(app, seen.scope, online, stamp) { 
                        repo?.pr?.let {
                            PrCard(it, online && work.doing.isEmpty()) {
                                work.start("Reading the logs…") {
                                    app.core.fixChecks(id)
                                    onClose()
                                }
                            }
                        }
                    }
                } else Box(Modifier.fillMaxSize(), Alignment.Center) { Spinner(24.dp) }
            }
            if (repo != null) GitBar(app, repo, online, work, { sheets("commit") }, { work.start("Pushing…") { push() } }, { sheets("pr") }) {
                app.core.askToCatchUp(id)
                onClose()
            }
        }
        if (repo != null && sheet == "commit") CommitSheet(app, chat, repo, online, message, work, { paths, on ->
            work.start("Committing…") {
                try {
                    app.core.commit(id, message.value, paths)
                } catch (e: CancellationException) {
                    if (on) onLost("Changes was closed before the commit was done, so nothing was pushed. Push from there.")
                    throw e
                }
                message.value = ""
                sheet = ""
                if (on) {
                    work.next("Pushing…", "Committed, but not pushed. ")
                    push()
                }
            }
        }) { sheets("") }
        if (sheet == "pr") PrSheet(app, chat, online, work) { sheets("") }
    }

/** What is over the files in their list. */
private const val HEADS = 2

/** The changed files of `scope`, read again when `stamp` changes, with `top` over them, at `start` first. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun FileList(app: App, scope: Scope, online: Boolean, stamp: Int, start: String? = null, top: @Composable () -> Unit = {}) {
    var files by remember { mutableStateOf<List<FileChange>?>(null) }
    var error by remember { mutableStateOf("") }
    var open by rememberSaveable { mutableStateOf(listOf<String>()) }
    // Where `start` is among them.
    var begin by remember { mutableIntStateOf(-1) }
    LaunchedEffect(online, stamp) {
        if (!online) return@LaunchedEffect
        try {
            // It can be megabytes: not read on the UI thread.
            val got = withContext(Dispatchers.Default) { app.core.changes(scope) }
            if (files == null && got.size == 1) open = listOf(got[0].path)
            if (files == null) begin = got.indexOfFirst { it.path == start }
            files = got
            error = ""
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = why(e)
        }
    }
    val list = rememberLazyListState()
    // Only once: after that the user is somewhere else.
    var begun by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(begin) {
        val at = begin.takeIf { it >= 0 && !begun } ?: return@LaunchedEffect
        begun = true
        open = listOf(start.orEmpty())
        list.scrollToItem(HEADS + at)
    }
    val coroutines = rememberCoroutineScope()
    val shown = files
    val style = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
    LazyColumn(Modifier.fillMaxSize(), list, PaddingValues(bottom = 24.dp)) {
        item { top() }
        item {
            if (shown == null && !online) Box(Modifier.padding(14.dp)) {
                Note(R.drawable.cloud_off, "Opens when ${app.computerName()} is back")
            }
            else if (shown == null && error.isEmpty()) Box(Modifier.fillMaxWidth().padding(40.dp), Alignment.Center) { Spinner(24.dp) }
            else if (shown == null) Box(Modifier.padding(14.dp)) { ErrorNote(error) }
            else if (shown.isEmpty()) FrameNote("No changes")
            else if (start != null && shown.none { it.path == start }) FrameNote("${start} is not among these changes")
            else if (shown.size > 1) Row(
                Modifier.padding(horizontal = 14.dp, vertical = 8.dp), Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    "${shown.size} files", color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall,
                )
                Counts(shown.sumOf { it.additions }, shown.sumOf { it.deletions })
            }
        }
        var at = HEADS
        for (file in shown.orEmpty()) {
            val its = file.path in open
            val head = at
            stickyHeader(file.path) {
                FileHead(file, its) {
                    open = if (its) open - file.path else open + file.path
                    // Folded from deep inside, its head is where the next file would be.
                    if (its && list.firstVisibleItemIndex > head) coroutines.launch { list.scrollToItem(head) }
                }
            }
            at += 1
            if (!its) continue
            items(file.rows, contentType = { it.kind == DiffKind.GAP }) { DiffLine(it, style) }
            item { if (file.note.isEmpty()) Spacer(Modifier.size(10.dp)) else FrameNote(file.note) }
            at += file.rows.size + 1
        }
    }
}

@Composable
private fun FileHead(file: FileChange, open: Boolean, onClick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Column(Modifier.fillMaxWidth().background(colours.background)) {
        Row(
            Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = onClick).heightIn(min = 48.dp)
                .padding(horizontal = 14.dp, vertical = 6.dp),
            Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
        ) {
            Icon(
                painterResource(if (open) R.drawable.chevron_down else R.drawable.chevron_right),
                if (open) "Fold" else "Show the lines", Modifier.size(14.dp), tint = colours.onSurfaceVariant,
            )
            Column(Modifier.weight(1f)) {
                Text(
                    file.name, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium,
                    maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                )
                // The end of a path says the most.
                if (file.about.isNotEmpty()) Text(
                    file.about, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
                    maxLines = 1, overflow = TextOverflow.StartEllipsis,
                )
            }
            Counts(file.additions, file.deletions)
            val (letter, tone) = when (file.change) {
                Change.ADDED -> "A" to colours.secondary
                Change.MODIFIED -> "M" to colours.primary
                Change.DELETED -> "D" to colours.error
                Change.RENAMED -> "R" to colours.tertiary
            }
            Text(
                letter, Modifier.background(tone.copy(alpha = .18f), RoundedCornerShape(9.dp)).padding(horizontal = 6.dp),
                color = tone, style = MaterialTheme.typography.labelSmall, fontWeight = FontWeight.SemiBold,
            )
        }
        HorizontalDivider(color = colours.outlineVariant)
    }
}

/** One line with its number and mark. What does not fit goes on under its own text, as far in. */
@Composable
private fun DiffLine(row: DiffRow, style: TextStyle) {
    val colours = MaterialTheme.colorScheme
    if (row.kind == DiffKind.GAP) {
        Text(
            if (row.text.isEmpty()) "⋯" else "⋯ ${row.text}",
            Modifier.fillMaxWidth().background(colours.surfaceContainerLowest).padding(horizontal = 14.dp, vertical = 4.dp),
            color = colours.onSurfaceVariant, style = style, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        return
    }
    val tone = tone(row.kind == DiffKind.ADD, row.kind == DiffKind.DEL)
    Row(Modifier.fillMaxWidth().background(tone?.copy(alpha = .13f) ?: Color.Transparent)) {
        // Four digits, at any text size.
        val digit = rememberDigit(style)
        Text(
            row.number?.toString().orEmpty(), Modifier.width(digit * 4 + 8.dp), color = colours.onSurfaceVariant,
            style = style, textAlign = TextAlign.End, maxLines = 1, softWrap = false,
        )
        Text(
            when (row.kind) {
                DiffKind.ADD -> "+"
                DiffKind.DEL -> "−"
                else -> ""
            },
            Modifier.width(digit + 12.dp), color = tone ?: Color.Unspecified, style = style, textAlign = TextAlign.Center,
        )
        // Not so far that there is no room left.
        val inside = row.text.indexOfFirst { it != ' ' }.coerceIn(0, 12)
        val hang = with(LocalDensity.current) { (digit * inside).toSp() }
        Text(
            row.text, Modifier.weight(1f).padding(end = 8.dp), color = colours.onSurface,
            style = style.copy(textIndent = TextIndent(restLine = hang)),
        )
    }
}

@Composable
private fun rememberDigit(style: TextStyle) = with(LocalDensity.current) {
    val measurer = rememberTextMeasurer()
    remember(style, density, fontScale) { measurer.measure("0", style).size.width }.toDp()
}

@Composable
private fun tone(added: Boolean, deleted: Boolean) = when {
    added -> MaterialTheme.colorScheme.secondary
    deleted -> MaterialTheme.colorScheme.error
    else -> null
}

/** Lines of a step that show before "Show all". */
private const val FEW = 12

/** What went into a step and what came back. */
@Composable
fun StepSheet(app: App, id: String, version: Int, online: Boolean, onClose: () -> Unit) {
    var step by remember(id) { mutableStateOf<StepView?>(null) }
    var gone by remember(id) { mutableStateOf(false) }
    // Read again only while it runs, or the rest of it is still to come.
    LaunchedEffect(id, online, if (step?.running != false || step?.away == true) version else 0) {
        val got = withContext(Dispatchers.Default) { app.core.step(id) }
        if (got == null) gone = true else step = got
    }
    LaunchedEffect(gone) { if (gone) onClose() }
    val its = step ?: return
    val colours = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.bodySmall
    val code = small.copy(fontFamily = LocalCodeFont.current)
    var allIn by rememberSaveable(id) { mutableStateOf(false) }
    var allOut by rememberSaveable(id) { mutableStateOf(false) }
    Sheet(onClose) {
        Row(
            Modifier.padding(bottom = 10.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
        ) {
            if (its.running) Spinner()
            else if (its.failed) Icon(painterResource(R.drawable.circle_x), "Failed", Modifier.size(16.dp), tint = colours.error)
            Text(its.verb, fontWeight = FontWeight.Medium)
            Text(
                its.target, Modifier.weight(1f), style = code, maxLines = 3, overflow = TextOverflow.Ellipsis,
            )
            if (its.took.isNotEmpty()) Text(its.took, color = colours.onSurfaceVariant, style = small)
        }
        LazyColumn(Modifier.weight(1f, fill = false)) {
            part(its.input, allIn, false, small, code) { allIn = true }
            if (its.input.isNotEmpty() && its.output.isNotEmpty()) item { Spacer(Modifier.size(10.dp)) }
            // What went wrong is most often said at the end.
            part(its.output, allOut || its.failed, its.failed, small, code) { allOut = true }
            if (its.cut) item {
                Text(
                    "The rest was not kept", Modifier.padding(top = 6.dp), color = colours.onSurfaceVariant, style = small,
                )
            }
            if (its.output.isEmpty() && !its.running) item {
                val none = if (!its.away) "No output" else if (online) "Getting the output…"
                else "The output is on ${app.computerName()}"
                Text(none, Modifier.padding(top = 10.dp), color = colours.onSurfaceVariant, style = small)
            }
        }
    }
}

/** A box of lines, of which only those on screen are drawn. */
private fun LazyListScope.part(
    lines: List<StepLine>, all: Boolean, failed: Boolean, prose: TextStyle, code: TextStyle, onAll: () -> Unit,
) {
    // Not for the sake of a line or two.
    val folded = !all && lines.size > FEW + 3
    val shown = if (folded) lines.take(FEW) else lines
    itemsIndexed(shown) { at, line ->
        val top = if (at == 0) 8.dp else 0.dp
        val bottom = if (at == shown.lastIndex && !folded) 8.dp else 0.dp
        val colours = MaterialTheme.colorScheme
        val tone = tone(line.kind == StepKind.ADD, line.kind == StepKind.DEL)
        Box(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(top, top, bottom, bottom))
                .background(colours.surfaceContainerLowest).padding(top = top, bottom = bottom),
        ) {
            Text(
                line.text,
                Modifier.fillMaxWidth().background(tone?.copy(alpha = .13f) ?: Color.Transparent)
                    .padding(horizontal = 10.dp, vertical = 1.dp),
                color = when {
                    line.kind == StepKind.NAME || line.kind == StepKind.PROSE -> colours.onSurfaceVariant
                    failed -> colours.error
                    else -> colours.onSurface
                },
                style = if (line.kind == StepKind.PROSE) prose else code,
                // One line can be a whole file.
                maxLines = if (folded) 6 else Int.MAX_VALUE, overflow = TextOverflow.Ellipsis,
            )
        }
    }
    if (folded) item {
        Text(
            "Show all ${lines.size} lines",
            Modifier.fillMaxWidth().clip(RoundedCornerShape(bottomStart = 8.dp, bottomEnd = 8.dp))
                .background(MaterialTheme.colorScheme.surfaceContainerLowest)
                .clickable(role = Role.Button, onClick = onAll).padding(horizontal = 10.dp, vertical = 12.dp),
            color = MaterialTheme.colorScheme.primary, style = prose, fontWeight = FontWeight.Medium,
        )
    }
}

/** The agent's reasoning, folded to one line. Some agents do not tell it: the line is all then. */
@Composable
fun Thought(heading: String, text: String) = Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
    var open by rememberSaveable { mutableStateOf(false) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    Row(
        Modifier.fillMaxWidth().clickable(text.isNotEmpty()) { open = !open }.padding(vertical = 2.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        if (text.isNotEmpty()) Icon(
            painterResource(if (open) R.drawable.chevron_down else R.drawable.chevron_right),
            if (open) "Fold" else "Show the reasoning", Modifier.size(14.dp), tint = muted,
        )
        Text(heading, color = muted, style = small)
    }
    if (open) Text(text, Modifier.padding(start = 20.dp), color = muted, style = small)
}

/** A code block of a reply: its language, a button that copies it, and the code in colours. Code is
 * written for its line breaks, so its lines do not wrap: a long one is dragged into sight. */
@Composable
fun CodeBlock(code: String, language: String?, style: TextStyle, palette: String, dark: Boolean) {
    val colours = MaterialTheme.colorScheme
    val text = remember(code, language, palette, dark) { painted(code, language.orEmpty(), palette, dark) }
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(colours.surfaceContainerLowest),
    ) {
        Row(Modifier.fillMaxWidth().padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(
                language.orEmpty(), Modifier.weight(1f), color = colours.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            Copy(code)
        }
        Text(
            text, Modifier.horizontalScroll(rememberScrollState()).padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
            color = colours.onSurface, style = style, softWrap = false,
        )
    }
}

private fun painted(code: String, language: String, palette: String, dark: Boolean): AnnotatedString {
    val paints = paintCode(code, language, palette, dark)
    return buildAnnotatedString {
        append(code)
        for (it in paints) addStyle(SpanStyle(Color(0xFF000000 or it.colour.toLong())), it.start.toInt(), it.end.toInt())
    }
}

/** Puts `text` on the clipboard, and says so for a moment. */
@Composable
private fun Copy(text: String) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var done by remember { mutableStateOf(false) }
    IconButton({
        val board = context.getSystemService(ClipboardManager::class.java)
        // More than Android hands over at once is refused.
        done = runCatching { board.setPrimaryClip(ClipData.newPlainText("Code", text)) }.isSuccess
        scope.launch {
            delay(1500)
            done = false
        }
    }, Modifier.size(40.dp)) {
        Icon(
            painterResource(if (done) R.drawable.check else R.drawable.copy), if (done) "Copied" else "Copy code",
            Modifier.size(16.dp),
            tint = if (done) MaterialTheme.colorScheme.secondary else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
