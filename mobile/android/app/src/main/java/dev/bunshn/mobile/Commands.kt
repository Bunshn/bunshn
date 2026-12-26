package dev.bunshn.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Colours
import uniffi.bunshn_mobile_core.Command
import uniffi.bunshn_mobile_core.CommandIs
import uniffi.bunshn_mobile_core.Line
import uniffi.bunshn_mobile_core.Output

/** What the agent of a thread runs, and the desktop's terminal: to read, and to stop. `start` is the one
 * to begin with. */
@Composable
fun Commands(app: App, chat: Chat, start: Long, online: Boolean, version: Int, onClose: () -> Unit) =
    // Output may hold keys: in no screenshot, and not in the list of recent apps.
    Dialog(onClose, DialogProperties(usePlatformDefaultWidth = false, securePolicy = SecureFlagPolicy.SecureOn)) {
        val id = chat.threadId
        val colours = MaterialTheme.colorScheme
        val life = LocalLifecycleOwner.current
        val scope = rememberCoroutineScope()
        // How long one runs is said in minutes.
        var tick by remember { mutableIntStateOf(0) }
        val all = remember(version, tick) { app.core.commands(id) }
        var pick by rememberSaveable { mutableStateOf<Long?>(start) }
        val here = all.list.find { it.run.toLong() == pick } ?: all.list.firstOrNull()
        val run = here?.run
        // It stays when another one starts.
        var gone by rememberSaveable { mutableStateOf(false) }
        LaunchedEffect(run, all.known) {
            // The list of before may not have it yet.
            if (all.known && start != ANY && all.list.none { it.run.toLong() == start }) gone = true
            if (all.known) pick = run?.toLong()
        }
        LaunchedEffect(all.running > 0u) {
            if (all.running > 0u) life.repeatOnLifecycle(Lifecycle.State.STARTED) {
                while (true) {
                    tick++
                    delay(30_000)
                }
            }
        }
        // Nothing of it is sent to a phone that is in a pocket.
        LaunchedEffect(Unit) {
            life.repeatOnLifecycle(Lifecycle.State.STARTED) {
                try {
                    awaitCancellation()
                } finally {
                    app.core.leaveCommands()
                }
            }
        }
        var size by rememberSaveable { mutableFloatStateOf(12.5f) }
        var stopping by remember { mutableStateOf<ULong?>(null) }
        var error by remember(run) { mutableStateOf("") }
        val computer = remember { app.computerName() }
        Surface(Modifier.fillMaxSize()) {
            Column(Modifier.systemBarsPadding()) {
                Row(Modifier.padding(end = 14.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClose) { Icon(painterResource(R.drawable.x), "Close") }
                    Column(Modifier.weight(1f)) {
                        Text(
                            here?.title ?: "Commands", maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.titleSmall,
                        )
                        if (here != null) Text(
                            "${here.line} · $computer", color = colours.onSurfaceVariant,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    if (here?.`is` == CommandIs.RUNNING) OutlinedButton(
                        {
                            stopping = run
                            error = ""
                            scope.launch {
                                try {
                                    app.core.stopCommand(id, here.run)
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (e: Exception) {
                                    error = why(e)
                                    stopping = null
                                }
                            }
                        },
                        Modifier.padding(start = 10.dp), online && stopping != run, MaterialTheme.shapes.medium,
                        ButtonDefaults.outlinedButtonColors(contentColor = colours.error),
                        contentPadding = PaddingValues(horizontal = 14.dp),
                    ) {
                        Icon(painterResource(R.drawable.stop), null, Modifier.padding(end = 8.dp).size(13.dp))
                        Text(if (stopping == run) "Stopping…" else "Stop")
                    }
                }
                if (all.list.isNotEmpty()) Row(
                    Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 14.dp, vertical = 10.dp),
                    Arrangement.spacedBy(8.dp),
                ) {
                    for (its in all.list) PickChip(its.run == run, { pick = its.run.toLong() }) {
                        val view = remember { BringIntoViewRequester() }
                        LaunchedEffect(its.run == run) { if (its.run == run) view.bringIntoView() }
                        val dot = when (its.`is`) {
                            CommandIs.RUNNING -> colours.secondary
                            CommandIs.FAILED -> colours.error
                            else -> null
                        }
                        if (dot != null) Box(Modifier.padding(end = 6.dp).size(7.dp).background(dot, CircleShape))
                        Text(its.title, Modifier.bringIntoViewRequester(view).widthIn(max = 200.dp), fontSize = 14.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                if (gone) Box(Modifier.padding(14.dp, 6.dp)) { Note(R.drawable.terminal, "That command is no longer in the list") }
                if (error.isNotEmpty()) Box(Modifier.padding(14.dp, 6.dp)) { ErrorNote(error) }
                if (!online) Box(Modifier.padding(14.dp, 6.dp)) {
                    val seen = here?.seenAt?.let { "Last seen ${clock(LocalContext.current, it)}" }
                    Note(R.drawable.cloud_off, "$computer is away", under = seen ?: "")
                }
                Box(Modifier.fillMaxSize().background(colours.surfaceContainerLowest)) {
                    key(run) { Terminal(app, id, here, all.known, online, computer, size) { size = it } }
                }
            }
        }
    }

/** What a command writes, as it comes; `size` is that of the text, which a pinch changes. */
@Composable
private fun Terminal(
    app: App, id: String, command: Command?, known: Boolean, online: Boolean, computer: String,
    size: Float, onSize: (Float) -> Unit,
) {
    val colours = MaterialTheme.colorScheme
    val look = Colours(
        app.prefs.isDark(), colours.onSurface.rgb(), colours.surfaceContainerLowest.rgb(), colours.primary.rgb(),
    )
    val list = rememberLazyListState()
    var out by remember { mutableStateOf<Output?>(null) }
    val life = LocalLifecycleOwner.current
    LaunchedEffect(look) {
        life.repeatOnLifecycle(Lifecycle.State.STARTED) {
            app.core.watchCommand(id, command?.run)
            var seen = 0u
            while (true) {
                val next = withContext(Dispatchers.Default) { app.core.output(seen, look) }
                seen = next.version
                next.lines?.let { list.hold(it) }
                out = next
                // Drawn a few times a second, however fast it comes.
                delay(150)
            }
        }
    }
    val lines = out?.lines
    if (command == null || lines == null) return Box(Modifier.fillMaxSize().padding(28.dp), Alignment.Center) {
        val words = when {
            command == null && known -> "No commands. What an agent starts for longer, such as a development server, is here."
            !online -> "This opens when $computer is back."
            else -> return@Box Spinner(24.dp)
        }
        Text(words, color = colours.onSurfaceVariant, textAlign = TextAlign.Center)
    }
    val now by rememberUpdatedState(size)
    val pinch = Modifier.pointerInput(Unit) {
        awaitEachGesture {
            awaitFirstDown(false, PointerEventPass.Initial)
            do {
                val event = awaitPointerEvent(PointerEventPass.Initial)
                if (event.changes.count { it.pressed } > 1) {
                    onSize((now * event.calculateZoom()).coerceIn(7f, 24f))
                    event.changes.forEach { it.consume() }
                }
            } while (event.changes.any { it.pressed })
        }
    }
    val style = TextStyle(
        colours.onSurface, size.sp, fontFamily = LocalCodeFont.current, lineHeight = (size * 1.5f).sp,
        // Every row is as high as the next one, also those of a line that wraps.
        lineHeightStyle = LineHeightStyle(LineHeightStyle.Alignment.Center, LineHeightStyle.Trim.None),
    )
    val whole = out?.screen == true
    // Plain lines wrap; a program that draws the whole screen is as wide as on the computer.
    Box(pinch.fillMaxSize().then(if (whole) Modifier.horizontalScroll(rememberScrollState()) else Modifier)) {
        LazyColumn(
            if (whole) Modifier.fillMaxHeight() else Modifier.fillMaxSize(), list,
            PaddingValues(horizontal = 12.dp, vertical = 8.dp), reverseLayout = true, verticalArrangement = Arrangement.Top,
        ) {
            // The list stays where its lowest item is: at the end, that is this one.
            item("end") { Spacer(Modifier.height(1.dp)) }
            items(lines.asReversed(), { it.key.toLong() }) {
                Text(remember(it) { it.inked(colours.onSurface) }, style = style, softWrap = !whole)
            }
        }
    }
    val away by remember { derivedStateOf { list.firstVisibleItemIndex > 0 } }
    val scope = rememberCoroutineScope()
    if (away) Box(Modifier.fillMaxSize().padding(14.dp), Alignment.BottomEnd) {
        FilledIconButton(
            { scope.launch { list.scrollToItem(0) } }, Modifier.size(46.dp), shape = CircleShape,
            colors = IconButtonDefaults.filledIconButtonColors(colours.surfaceContainerHigh, colours.onSurface),
        ) { Icon(painterResource(R.drawable.chevron_down), "To the end", Modifier.size(20.dp)) }
    }
}

/** Who has scrolled up goes on reading the same lines, however many come. */
private fun LazyListState.hold(lines: List<Line>) {
    val first = layoutInfo.visibleItemsInfo.firstOrNull() ?: return
    val key = first.key as? Long ?: return
    val at = lines.binarySearchBy(key) { it.key.toLong() }
    // The "end" item is before them.
    if (at >= 0) requestScrollToItem(lines.size - at, -first.offset)
}

private fun Color.rgb() = toArgb().toUInt() and 0xFFFFFFu

private fun Line.inked(plain: Color): AnnotatedString = buildAnnotatedString {
    append(text)
    val colour = { rgb: UInt -> Color(0xFF000000L or rgb.toLong()) }
    for (it in inks) addStyle(
        SpanStyle(
            (it.colour?.let(colour) ?: plain).copy(if (it.faint) .7f else 1f),
            fontWeight = if (it.bold) FontWeight.SemiBold else null,
            fontStyle = if (it.italic) FontStyle.Italic else null,
            background = it.behind?.let(colour) ?: Color.Unspecified,
            textDecoration = if (it.underline) TextDecoration.Underline else null,
        ),
        it.start.toInt(), it.end.toInt(),
    )
}
