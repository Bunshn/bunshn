package dev.bunshn.mobile

import android.graphics.BitmapFactory
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.unit.sp
import com.mikepenz.markdown.compose.components.markdownComponents
import com.mikepenz.markdown.compose.elements.MarkdownCodeBlock
import com.mikepenz.markdown.compose.elements.MarkdownCodeFence
import com.mikepenz.markdown.m3.Markdown
import com.mikepenz.markdown.m3.markdownColor
import com.mikepenz.markdown.m3.markdownTypography
import com.mikepenz.markdown.model.State
import com.mikepenz.markdown.model.markdownAnimations
import com.mikepenz.markdown.model.parseMarkdownFlow
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.dropWhile
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import android.os.SystemClock
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filterNotNull
import uniffi.bunshn_mobile_core.quietMs
import uniffi.bunshn_mobile_core.Answer
import uniffi.bunshn_mobile_core.Ask
import uniffi.bunshn_mobile_core.Over
import uniffi.bunshn_mobile_core.AskLine
import uniffi.bunshn_mobile_core.Audio
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Doc
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.LineKind
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Picture
import uniffi.bunshn_mobile_core.Said
import uniffi.bunshn_mobile_core.Spot
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Voice
import uniffi.bunshn_mobile_core.WidgetDid
import uniffi.bunshn_mobile_core.Worker
import uniffi.bunshn_mobile_core.WorkerKind
import uniffi.bunshn_mobile_core.WorkerState

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatScreen(app: App, chat: Chat, link: Link, version: Int) {
    Peek.thread = chat.threadId
    Peeks(app)
    val core = app.core
    // While this screen is up, its thread is read.
    DisposableEffect(Unit) {
        app.chatUp = true
        onDispose { app.chatUp = false }
    }
    val online = link == Link.Online
    // The core keeps what is typed, as it may change elsewhere too.
    var draft by remember(chat.key, chat.refilled) { mutableStateOf(core.text()) }
    var error by remember(chat.key) { mutableStateOf("") }
    var sent by remember { mutableIntStateOf(0) }
    // The turn whose changes are open ("" for all of them) with their title and the file to begin at,
    // and the open step.
    var diff by rememberSaveable(chat.key) { mutableStateOf<Triple<String, String, String?>?>(null) }
    var step by rememberSaveable(chat.key) { mutableStateOf<String?>(null) }
    // The command and the page that are open, or `ANY`.
    var commands by rememberSaveable(chat.key) { mutableStateOf<Long?>(null) }
    // Another thread than this chat's, when a script of its report was run.
    var commandsOf by rememberSaveable(chat.key) { mutableStateOf("") }
    var pad by rememberSaveable(chat.key) { mutableStateOf<Long?>(null) }
    var work by rememberSaveable(chat.key) { mutableStateOf(false) }
    var events by rememberSaveable(chat.key) { mutableStateOf(false) }
    // What a widget opens: the memory of a project, at a note or at none (0), and the automations.
    var memory by rememberSaveable(chat.key) { mutableStateOf<String?>(null) }
    var note by rememberSaveable(chat.key) { mutableStateOf(0L) }
    var automations by rememberSaveable(chat.key) { mutableStateOf(false) }
    // From the row of the finished ones in the thread list.
    LaunchedEffect(chat.key) {
        if (app.workOf == chat.threadId) work = true
        app.workOf = null
    }
    // The requests whose cards are all on the screen.
    var sight by remember(chat.key) { mutableStateOf<List<String>?>(null) }
    val doc = { its: Doc ->
        core.saw(its.threadId)
        when (val spot = its.spot) {
            is Spot.File -> Peek.at(spot.path, null, its.threadId)
            is Spot.Page -> pad = spot.id
            else -> {}
        }
    }
    val ran = { thread: String, run: Long ->
        commandsOf = thread
        commands = run
    }
    // What the play buttons say of the last runs.
    LaunchedEffect(chat.threadId, link, commands == null) {
        if (commands == null && chat.threadId.isNotEmpty()) core.readCommands(chat.threadId)
    }
    val go = { spot: Spot ->
        when (spot) {
            is Spot.File -> Peek.at(spot.path, spot.line?.toInt())
            is Spot.Change -> diff = Triple(spot.turnId, spot.title, spot.path)
            is Spot.Page -> pad = spot.id
            is Spot.Command -> commands = spot.run.toLong()
        }
    }
    val open = { worker: Worker ->
        when (worker.kind) {
            WorkerKind.SUB_THREAD -> if (!app.held()) core.open(worker.id)
            // Without steps to read, what went in and came back.
            WorkerKind.HELPER -> if (!worker.opens) step = worker.id else if (!app.held()) core.openHelper(worker.under, worker.id)
            WorkerKind.COMMAND -> commands = worker.id.toLong()
        }
    }
    val prefs = app.prefs
    val speakOn = prefs.readAloud
    // The mic is live: speech would be heard as dictation.
    val listening = app.dictation.listening
    val leave = {
        if (!app.held()) {
            core.leave()
            app.changed()
        }
    }
    BackHandler(onBack = leave)
    // A helper's chat is only read.
    val helper = chat.helper

    // Read each finished reply aloud. A new turn (or leaving) cancels the reading.
    var before by remember(chat.key) { mutableStateOf(chat.status) }
    LaunchedEffect(chat.status, speakOn, listening) {
        val finished = before != Status.IDLE && chat.status == Status.IDLE
        before = chat.status
        if (finished && speakOn && !listening) {
            app.speaking++
            try {
                val voice = core.voice()
                // Not downloaded unasked; while it arrives, nothing is read.
                if (voice is Voice.Missing) app.voiceAsk = true
                if (voice != Voice.Ready) return@LaunchedEffect
                coroutineScope {
                    // One sentence ahead of the one that is heard.
                    val spoken = Channel<Audio>()
                    launch {
                        for (text in core.speakable()) spoken.send(core.speak(text))
                        spoken.close()
                    }
                    ducked(app) { for (audio in spoken) play(audio) }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = why(e)
            } finally {
                app.speaking--
                app.update.later()
            }
        }
    }

    var sheet by remember(chat.key) { mutableStateOf(false) }
    var finding by rememberSaveable(chat.key) { mutableStateOf(false) }
    if (app.voiceAsk) VoiceDialog(app, version)
    if (sheet) ThreadSheet(app, chat, online, version, { diff = ALL }, { commands = ANY }, { pad = ANY }, { work = true }, { finding = true }, { events = true }) { sheet = false }
    if (events) EventsSheet(app, chat.threadId, version, online) { events = false }
    // While it connects, what is opened waits for that.
    val away = remember(link) { if (online || link == Link.Connecting) "" else app.computerName() }
    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = {
                    IconButton(leave) { Icon(painterResource(R.drawable.arrow_left), "Back") }
                },
                title = {
                    if (helper != null) HelperTitle(helper) else if (chat.title.isNotEmpty()) Title(chat) { sheet = true }
                },
                actions = {
                    if (helper != null) return@TopAppBar
                    if (chat.changes > 0u) IconButton({ diff = ALL }) {
                        Icon(
                            painterResource(R.drawable.file_diff), "All changes",
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton({ app.readAloud(!speakOn) { error = it } }) {
                        Icon(
                            painterResource(if (speakOn) R.drawable.volume_2 else R.drawable.volume_x), "Read replies aloud",
                            tint = if (speakOn) MaterialTheme.colorScheme.primary
                            else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
            )
        },
        bottomBar = {
            if (helper != null) return@Scaffold
            val asked = remember(version) { core.strip(emptyList()) != null }
            // Before the list is laid out it is not known what is in sight.
            val laid = sight != null || chat.missing || chat.items.isEmpty()
            val strip = remember(version, sight) { if (laid) core.strip(sight.orEmpty()) else null }
            if (finding) FindBar(app, version, online, chat.error) { finding = false }
            else Column {
                strip?.let { AskStrip(app, it) }
                PointStrip(app, version, online, go)
                Composer(
                    app, chat, version, asked, draft, link,
                    app.dictation.error.ifEmpty { error.ifEmpty { chat.error } },
                    onDraft = {
                        draft = it
                        core.typed(it)
                    },
                    onSend = {
                        core.send()
                        sent += 1
                    },
                    onRequest = {
                        // It is at the end.
                        if (chat.part > 0u) core.latest()
                        sent += 1
                    },
                    onWork = { work = true },
                    onWorker = open,
                )
            }
        },
    ) { inner ->
        if (chat.setup != null && chat.items.isEmpty()) {
            LaunchedEffect(Unit) { app.core.firstStartAgain() }
            val version = app.changes()
            val agents = remember(version) { app.core.firstStart() }
            Greeting(if (chat.setup?.checkout == "") "" else chat.project, agents, Modifier.padding(inner))
        }
        // Back from a sub-thread, its parent's chat is where it was.
        else if (chat.missing) Box(Modifier.padding(inner).fillMaxSize().padding(28.dp), Alignment.Center) {
            Text(
                "This chat is not saved on this phone. It opens when ${app.computerName()} is back.",
                color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center,
            )
        }
        else rememberSaveableStateHolder().SaveableStateProvider(chat.key) {
            Messages(app, chat, online, version, sent, Look(away, { step = it }, go, open, doc, chat.threadId, ran) { diff = Triple(it.turnId, it.title, null) }, { sight = it }, Modifier.padding(inner))
        }
    }
    diff?.let { (turn, title, file) -> Changes(app, chat, turn, title, file, online, version, { error = it }) { diff = null } }
    LaunchedEffect(diff) { if (diff != null) error = "" }
    commands?.let {
        val of = if (commandsOf.isEmpty()) chat else chat.copy(threadId = commandsOf)
        Commands(app, of, it, online, version) {
            commands = null
            commandsOf = ""
        }
    }
    pad?.let { ScratchpadScreen(app, chat, it, online, version) { pad = null } }
    if (work) WorkSheet(app, chat.threadId, version, online, open, {
        when (it) {
            is WidgetDid.Place -> go(it.spot)
            is WidgetDid.Thread -> if (!app.held()) core.open(it.id)
            is WidgetDid.Changes -> diff = ALL
            is WidgetDid.Commit -> diff = Triple(ALL.first, ALL.second, COMMIT)
            is WidgetDid.Commands -> commands = ANY
            is WidgetDid.Scratchpad -> pad = ANY
            is WidgetDid.Helper -> if (!it.opens) step = it.id else if (!app.held()) core.openHelper(chat.threadId, it.id)
            is WidgetDid.Memory -> {
                memory = it.project
                note = it.note ?: 0L
            }
            is WidgetDid.Automations -> automations = true
            else -> {}
        }
    }) { work = false }
    step?.let { StepSheet(app, it, version, online) { step = null } }
    memory?.let { project ->
        Dialog({ memory = null }, DialogProperties(usePlatformDefaultWidth = false)) {
            MemoryScreen(app, version, { memory = null }, project, note.takeIf { it != 0L }) {
                memory = null
                if (!app.held()) core.open(it)
            }
        }
    }
    if (automations) Dialog({ automations = false }, DialogProperties(usePlatformDefaultWidth = false)) {
        AutomationsScreen(app, link, version) { automations = false }
    }
    AskSheet(app, version)
}

/** All that the thread changed, from the first file on. */
private val ALL = Triple("", "Changes", null)

/** Opens what the agent did: a step by its id, a place, or the files of a turn, unless the computer is
 * `away`. */
private class Look(
    val away: String, val step: (String) -> Unit, val go: (Spot) -> Unit, val worker: (Worker) -> Unit, val doc: (Doc) -> Unit,
    val thread: String, val ran: (String, Long) -> Unit, val changed: (Item.Changed) -> Unit,
)

@Composable
private fun Title(chat: Chat, onOpen: () -> Unit) = Column(
    Modifier.clickable(chat.threadId.isNotEmpty(), "About this thread", Role.Button, onClick = onOpen),
) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp)
    Text(
        chat.title, fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold,
        maxLines = 1, overflow = TextOverflow.Ellipsis,
    )
    val part = @Composable { row: RowScope, icon: Int, text: String ->
        if (text.isNotEmpty()) with(row) {
            Icon(painterResource(icon), null, Modifier.padding(end = 5.dp).size(13.dp), tint = muted)
            Text(
                text, Modifier.padding(end = 10.dp).weight(1f, fill = false), color = muted, style = small,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        part(this, R.drawable.folder, chat.project)
        part(this, R.drawable.git_branch, chat.branch)
        chat.used?.context?.let { Fullness(it, small) }
    }
}

@Composable
private fun HelperTitle(helper: Worker) = Column {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall.copy(fontSize = 13.sp)
    Text(
        helper.title, fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold,
        maxLines = 1, overflow = TextOverflow.Ellipsis,
    )
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("Helper", color = muted, style = small)
        StateMark(helper.state, 0u)
        Text(ranFor(helper), color = muted, style = small, maxLines = 1)
        // The step that runs is not among the others yet.
        if (helper.state == WorkerState.WORKING) Text(helper.line, color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** Drawn from the bottom up, newest first: it opens at the latest message and stays on it while a
 * reply streams in, unless the user has scrolled up. `sent` goes up when a message is sent, and to go to the end. */
@Composable
private fun Messages(
    app: App, chat: Chat, online: Boolean, version: Int, sent: Int, look: Look, onSight: (List<String>) -> Unit, modifier: Modifier,
) {
    var went by rememberSaveable { mutableIntStateOf(0) }
    // Each part of a long chat is a list of its own.
    key(chat.part) { Part(app, chat, online, version, sent, look, onSight, modifier, went) { went = it } }
}

/** The end of a chat or, after a search, a part before that. `went` is the last message that this went
 * to, of those that the chat was sent to. */
@Composable
private fun Part(
    app: App, chat: Chat, online: Boolean, version: Int, sent: Int, look: Look, onSight: (List<String>) -> Unit,
    modifier: Modifier, went: Int, onWent: (Int) -> Unit,
) {
    // The "end" item is before them.
    val spot = if (chat.spot.isEmpty() || chat.went.toInt() == went) 0 else chat.items.asReversed().indexOfFirst { it.key == chat.spot } + 1
    val list = rememberLazyListState(spot)
    LaunchedEffect(spot, chat.went) {
        if (spot == 0) return@LaunchedEffect
        // With what was said before and after it.
        list.scrollToItem(spot, -list.layoutInfo.viewportSize.height / 3)
        onWent(chat.went.toInt())
    }
    val items by rememberUpdatedState(chat.items)
    val see by rememberUpdatedState(onSight)
    LaunchedEffect(list) {
        var moves = 0L
        snapshotFlow {
            val on = list.layoutInfo
            val whole = on.visibleItemsInfo.filter { it.offset >= on.viewportStartOffset && it.offset + it.size <= on.viewportEndOffset }
            val places = whole.associate { it.key to it.offset }
            if (on.totalItemsCount == 0) null else items.filter { it.key in places }.flatMap { shown ->
                val asks = when (val item = shown.item) {
                    is Item.Workers -> item.rows.mapNotNull { row -> row.ask?.open() }
                    is Item.Beside -> listOfNotNull(item.ask?.open())
                    else -> emptyList()
                }
                asks.map { it to places[shown.key] }
            }
        }.filterNotNull().collectLatest { asks ->
            val ids = asks.map { it.first }
            // Below a card that goes on moving, as a reply streams in, its buttons stay off (`settled`): the
            // strip has the request until it rests.
            val now = SystemClock.uptimeMillis()
            if (moves == 0L) moves = now
            see(if (now - moves > 2 * quietMs().toLong()) emptyList() else ids)
            delay(quietMs().toLong())
            moves = 0L
            see(ids)
        }
    }
    val inPart = chat.part > 0u
    LaunchedEffect(inPart && spot == 0, chat.newer, online) {
        if (!inPart || spot != 0) return@LaunchedEffect
        snapshotFlow { list.firstVisibleItemIndex }.collect {
            if (chat.newer != null) {
                if (it < 4) app.core.later()
            } else if (it == 0) app.core.latest()
        }
    }
    var seen by remember { mutableIntStateOf(sent) }
    LaunchedEffect(sent) {
        if (sent != seen) list.scrollToItem(0)
        seen = sent
    }
    // What was opened or folded last, and how it is then.
    val tapped = remember { arrayOfNulls<Pair<String, Boolean>>(1) }
    // The list stays with the item at its bottom. A sub-thread's card moves when it starts a turn,
    // so where one is there, hold on to the next item instead.
    remember(chat.items) {
        val shown = Snapshot.withoutReadObservation { list.layoutInfo.visibleItemsInfo }
        val turned = tapped[0]?.let { (key, open) -> chat.items.asReversed().indexOfFirst { it.key == key && it.item.isOpen() == open } } ?: -1
        val its = if (turned < 0) null else shown.firstOrNull { it.key == tapped[0]?.first }
        // What opens or folds comes in below what was tapped, which stays under the finger.
        if (turned >= 0) tapped[0] = null
        // A report gets lower as it opens. What is above it holds its top in place.
        val above = its?.let { shown.firstOrNull { up -> up.index == it.index + 1 } }
        if (above != null) list.requestScrollToItem(turned + 2, -above.offset)
        else if (its != null) list.requestScrollToItem(turned + 1, -its.offset)
        // It was folded from its end, with its head out of sight.
        else if (turned >= 0) list.requestScrollToItem(turned + 1, -list.layoutInfo.viewportSize.height / 2)
        else if (shown.firstOrNull()?.key.let { it.isCard() || it == LATER }) {
            val keys = chat.items.asReversed().map { it.key }
            shown.firstOrNull { !it.key.isCard() && it.key in keys }?.let {
                // The "end" item is before them.
                list.requestScrollToItem(keys.indexOf(it.key) + 1, -it.offset)
            }
        }
    }
    Box(modifier.fillMaxSize()) { Scrolls { scrolls -> LazyColumn(
        scrolls.fillMaxSize().padding(horizontal = 14.dp), state = list,
        contentPadding = PaddingValues(top = 8.dp, bottom = 24.dp),
        reverseLayout = true, verticalArrangement = Arrangement.Bottom,
    ) {
        // The list stays where its lowest item is: at the end, that is this one.
        item(if (chat.newer == null) "end" else LATER) {
            if (chat.newer != null && online) Box(Modifier.fillMaxWidth(), Alignment.Center) { Spinner(20.dp) }
        }
        items(chat.items.asReversed(), { it.key }) {
            val undone = Modifier.alpha(.5f).semantics(true) { stateDescription = "Rewound" }
            val mark = MaterialTheme.colorScheme.primary.copy(alpha = .1f)
            val here = if (it.key == chat.spot) Modifier.drawWithContent {
                drawContent()
                drawRoundRect(mark, cornerRadius = CornerRadius(14.dp.toPx()))
            } else Modifier
            Box(Modifier.padding(top = gap(it.item)).then(if (it.undone) here.then(undone) else here)) {
                ItemRow(app, it.item, online, version, look, it.said) { open ->
                    // The end of a report folds its head, which is the item before.
                    val key = it.key.removeSuffix(BODY)
                    tapped[0] = key to open
                    app.core.fold(key, open)
                }
            }
        }
        chat.first?.let { first ->
            item {
                LaunchedEffect(first) { app.core.earlier() }
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { Spinner(20.dp) }
            }
        }
    } }
        if (inPart) FilledTonalButton({ app.core.latest() }, Modifier.align(Alignment.BottomCenter).padding(bottom = 8.dp)) {
            Icon(painterResource(R.drawable.chevron_down), null, Modifier.padding(end = 6.dp).size(18.dp))
            Text("Back to latest")
        }
    }
}

/** What the key of an open report ends with, after that of its card. */
private const val BODY = " body"

/** The place of the messages behind the part that is shown. */
private const val LATER = "later"

private fun Item.isOpen() = when (this) {
    is Item.Turn -> open
    is Item.Line -> open
    is Item.Report -> card.open
    else -> null
}

/** What can be answered on its card: what was only kept of one cannot. */
private fun Ask.open() = id.takeIf { !closed }

private fun Any?.isCard() = this is String && startsWith("thread ")

/** `text` as markdown. It is parsed at once when it comes on screen: a chat that is shown again
 * needs its height to keep its place. While more of it streams in, the last result stays until
 * the next one is ready: the text would flicker otherwise. */
@Composable
private fun parsed(text: String): State {
    suspend fun parse(text: String) = parseMarkdownFlow(text).first { it !is State.Loading }
    val first = remember { text to runBlocking { parse(text) } }
    val now by rememberUpdatedState(text)
    val state by produceState(first.second) {
        snapshotFlow { now }.dropWhile { it == first.first }.collect { value = parse(it) }
    }
    return state
}

/** A reply as markdown: text in the reply font, code in the code font. `past`: grey. */
@Composable
fun Reply(text: String, prefs: Prefs, past: Boolean = false) {
    val type = MaterialTheme.typography.let { if (prefs.replyFont == "noto") it.inFamily(NotoSerif) else it }
    val app = MaterialTheme.typography
    val dark = prefs.isDark()
    val block = @Composable { source: String, language: String?, style: TextStyle ->
        // Not in the reply's font.
        MaterialTheme(typography = app) { CodeBlock(source, language, style, prefs.palette, dark) }
    }
    val code = type.bodyMedium.copy(fontFamily = LocalCodeFont.current)
    val back = MaterialTheme.colorScheme.surfaceContainerLowest
    // The renderer takes its other text styles from the theme.
    MaterialTheme(typography = type) {
        Links { Markdown(
            parsed(text),
            colors = markdownColor(
                text = if (past) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onBackground,
                codeBackground = back, inlineCodeBackground = back,
            ),
            animations = markdownAnimations { this },
            components = markdownComponents(
                codeBlock = { MarkdownCodeBlock(it.content, it.node, it.typography.code, block) },
                codeFence = { MarkdownCodeFence(it.content, it.node, it.typography.code, block) },
            ),
            typography = markdownTypography(
                h1 = type.headlineSmall, h2 = type.titleLarge, h3 = type.titleMedium,
                h4 = type.titleMedium, h5 = type.titleMedium, h6 = type.titleMedium,
                code = code, inlineCode = code,
                textLink = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.primary)),
            ),
        ) }
    }
}

@Composable
private fun ItemRow(app: App, item: Item, online: Boolean, version: Int, look: Look, said: Said?, onFold: (Boolean) -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    when (item) {
        is Item.User -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
            Surface(
                Modifier.padding(start = 48.dp), shape = RoundedCornerShape(14.dp),
                color = MaterialTheme.colorScheme.surfaceVariant, contentColor = MaterialTheme.colorScheme.onSurface,
            ) {
                Held(app, said, online) {
                    Column {
                        SentFiles(app, item.files)
                        if (item.text.isNotBlank()) Text(item.text, Modifier.padding(horizontal = 14.dp, vertical = 9.dp))
                    }
                }
            }
        }

        is Item.Report -> ReportHead(item.card, look.away, look.doc, onFold)
        // A sub-thread's blocks run in that thread's folder.
        is Item.ReportBody -> Playable(app, item.body.threadId.orEmpty(), online, version, look.ran) {
            ReportRest(app, item.body, look.away, look.doc) { onFold(false) }
        }

        is Item.Assistant -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (item.text.isNotBlank()) {
                // Not while it is still being written.
                if (item.live) Reply(item.text, app.prefs, item.past)
                else Playable(app, look.thread, online, version, look.ran) { Reply(item.text, app.prefs, item.past) }
            }
            Attached(app, item.images, item.files)
        }

        is Item.Html -> {
            val context = LocalContext.current
            Offer("HTML page", "Open") { openPage(context, item.src) }
        }

        is Item.Diagram -> Drawing(app, item.src, version)

        is Item.Note -> Text(item.text, color = muted, fontStyle = FontStyle.Italic)
        is Item.PassedOn -> PassedOnLine(app, item)
        is Item.Memo -> MemoCard(app, item.memo, online)

        is Item.Turn -> TurnHead(item, onFold)
        is Item.Line -> WorkLine(item, onFold)
        is Item.Step -> StepRow(item, look.step)
        is Item.Answered -> AnsweredLine(item, look.step)
        is Item.Changed -> ChangedRow(item, look.away) { look.changed(item) }

        is Item.Place -> PlaceCard(app, item, look.away, look.go)
        is Item.Workers -> WorkerBlock(app, item.rows, online, look.away, look.doc, look.worker)
        is Item.Beside -> BesideLine(app, item, online)
        is Item.Asks -> AskBox(app, item.ask, online)
        is Item.Again -> Again(app, online)
        is Item.Waiting -> WaitingMessage(app, item)
    }
}

/** A Mermaid or SVG drawing; a tap zooms it. */
@Composable
fun Drawing(app: App, src: String, version: Int) {
    // Each ask copies the whole PNG: none once it is drawn, until the theme changes.
    val dark = app.prefs.isDark()
    val drawn = remember(src, app.prefs.palette, dark) { arrayOf<Picture>(Picture.Pending) }
    // Out here: the frame's content is drawn again only when what it uses changes.
    val picture = remember(version, drawn) {
        if (drawn[0] == Picture.Pending) drawn[0] = app.core.picture(src)
        drawn[0]
    }
    Frame(Modifier.fillMaxWidth(), if (picture is Picture.Ready) ({ Peek.image = DRAWN + src }) else null) {
        when (picture) {
            is Picture.Ready -> {
                val bitmap = remember(picture) {
                    BitmapFactory.decodeByteArray(picture.png, 0, picture.png.size).asImageBitmap()
                }
                Image(bitmap, "Diagram", Modifier.fillMaxWidth(), contentScale = ContentScale.FillWidth)
            }

            is Picture.Failed -> FrameNote("Diagram: ${picture.why}")
            Picture.Pending -> FrameNote("Drawing the diagram…")
        }
    }
}

/** A message that the computer does not have yet: dimmed while there is a line that says why. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WaitingMessage(app: App, item: Item.Waiting) = Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.End) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    Surface(
        Modifier.padding(start = 48.dp).alpha(if (item.line.isEmpty()) 1f else .65f), shape = RoundedCornerShape(14.dp),
        color = colours.surfaceVariant, contentColor = colours.onSurface,
    ) {
        Column {
            SentFiles(app, item.files)
            if (item.text.isNotBlank()) Text(item.text, Modifier.padding(horizontal = 14.dp, vertical = 9.dp))
        }
    }
    if (item.line.isNotEmpty()) FlowRow(
        horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End), itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(R.drawable.clock), null, Modifier.size(14.dp), tint = muted)
        Text(item.line, color = muted, style = MaterialTheme.typography.bodySmall)
        if (item.takeBack) TextButton({
            app.core.takeBack(item.id)
            app.takenBack += 1
        }) { Text("Take back") }
    }
}

private val ASK = 15.5.sp

/** What an agent asks before it goes on. */
@Composable
fun AskBox(app: App, ask: Ask, online: Boolean, modifier: Modifier = Modifier) {
    val colours = MaterialTheme.colorScheme
    Surface(
        modifier.fillMaxWidth(), RoundedCornerShape(12.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, colours.tertiary),
    ) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (ask.title.isNotEmpty()) Text(ask.title, fontSize = ASK, fontWeight = FontWeight.Medium)
            Answers(app, ask, online && rested(app))
        }
    }
}

/** Whether requests can be answered: their buttons come on by themselves, a moment after an answer or the
 * sheet was in their place. */
@Composable
fun rested(app: App): Boolean {
    val version = app.changes()
    var moment by remember { mutableIntStateOf(0) }
    val rest = remember(version, moment) { app.core.rest() }
    LaunchedEffect(version, moment) {
        if (rest > 0u) {
            delay(rest.toLong())
            moment += 1
        }
    }
    return rest == 0u
}

/** What an agent asks, without its title, and what can be answered. Once it is `over` nothing can,
 * but what was typed stays. */
@Composable
fun Answers(app: App, ask: Ask, online: Boolean, over: Boolean = false, sheet: Boolean = false) {
    ask.beyond?.let { Beyond(it) } ?: run { if (ask.lines.isNotEmpty()) Allows(ask.lines) }
    // Only its word for why: plain text, without links.
    if (ask.says.isNotEmpty()) Column {
        val muted = MaterialTheme.colorScheme.onSurfaceVariant
        Text("The agent says:", color = muted, style = MaterialTheme.typography.bodySmall)
        Text("\u201c${ask.says}\u201d", color = muted, style = MaterialTheme.typography.bodyMedium)
    }
    if (ask.closed) for (its in ask.questions) Text(its.text, style = MaterialTheme.typography.bodyMedium)
    else if (ask.questions.isNotEmpty()) Questions(app, ask, online, over, sheet)
    else {
        val (still, card) = settled(ask.id)
        val live = online && still
        Column(card, Arrangement.spacedBy(if (sheet) 10.dp else 6.dp)) {
            if (ask.keys.isNotEmpty()) Keys(app, ask, live, over)
            else if (ask.settings) {
                if (!over) Actions {
                    if (ask.loads) Primary("Load once", live) { app.core.answer(ask.id, Answer.ONCE) }
                    Quiet("Go on without", live) { app.core.answer(ask.id, Answer.NO) }
                }
            } else Instead(app, ask, live, over) {
                Primary(ask.allow, live) { app.core.answer(ask.id, Answer.ONCE) }
                if (ask.always) Box {
                    var choose by remember(ask.id) { mutableStateOf(false) }
                    Secondary("Always allow", live, after = if (ask.lasts.isEmpty()) null else R.drawable.chevron_down) {
                        if (ask.lasts.isEmpty()) app.core.answer(ask.id, Answer.ALWAYS) else choose = true
                    }
                    DropdownMenu(choose && live, { choose = false }) {
                        for (its in ask.lasts) DropdownMenuItem({ Text(its.label) }, {
                            choose = false
                            app.core.answer(ask.id, its.answer)
                        })
                    }
                }
                Quiet("Deny", live) { app.core.answer(ask.id, Answer.NO) }
            }
        }
    }
}

/** An agent wants more than it has itself: the task, each setting that goes beyond with the agent's
 * own under it, and the rest of the setup. All of it is plain text. */
@Composable
private fun Beyond(card: Over) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    card.task?.let {
        // Framed and named: its lines are not the card's.
        val label = if (card.cut) "Task \u00b7 goes on beyond what is shown" else "Task"
        Allows(listOf(AskLine(label, LineKind.NAME), AskLine(it, LineKind.PROSE)))
    }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(mark(card.harness)), null, Modifier.size(16.dp))
        Text(card.runs, style = MaterialTheme.typography.bodyMedium)
    }
    for (its in card.over) Column {
        Text(its.wanted, color = MaterialTheme.colorScheme.tertiary, style = MaterialTheme.typography.bodyMedium)
        Text("This thread: ${its.own}", color = muted, style = small)
    }
    if (card.rest.isNotEmpty()) Text(card.rest, color = muted, style = small)
}

/** Under what an agent asks: `answers`, and a field for what it should do instead. With something in
 * that, the answer is a no with those words. */
@Composable
private fun Instead(app: App, ask: Ask, online: Boolean, over: Boolean, answers: @Composable RowScope.() -> Unit) {
    val id = ask.id
    // The core keeps it, also what was typed in the sheet or on another device.
    var typed by remember(id, ask.filled) { mutableStateOf((app.core.begun(id) ?: ask).instead) }
    val type = { text: String ->
        typed = text
        app.typing(id, text.isNotBlank())
        app.core.fill(id, listOf(emptyList()), listOf(text))
    }
    if (over && typed.isBlank()) return
    if (typed.isBlank()) Actions(answers)
    Field(typed, type, "Or say what to do instead", Modifier.fillMaxWidth())
    if (typed.isNotBlank() && !over) Actions {
        Primary("Deny and send", online) {
            app.answering -= id
            app.core.deny(id, typed)
        }
        Quiet("Cancel", true) { type("") }
    }
}

/** The keys a tool needs. They are only in memory here, and gone with the card. */
@Composable
private fun Keys(app: App, ask: Ask, online: Boolean, over: Boolean) {
    var typed by remember(ask.id) { mutableStateOf(ask.keys.map { "" }) }
    // What is typed here goes with the card, also when it is only scrolled away.
    DisposableEffect(ask.id) { onDispose { app.answering -= ask.id } }
    if (over) return
    ask.keys.forEachIndexed { at, name ->
        Field(
            typed[at], {
                typed = typed.mapIndexed { i, old -> if (i == at) it else old }
                app.typing(ask.id, typed.any { text -> text.isNotBlank() })
            }, name,
            Modifier.fillMaxWidth(), secret = true,
        )
    }
    Text(
        ask.keysNote, color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = MaterialTheme.typography.bodyMedium,
    )
    Actions {
        Primary(ask.allow, online) {
            app.answering -= ask.id
            app.core.allowWithKeys(ask.id, typed)
        }
        Quiet("Deny", online) { app.core.answer(ask.id, Answer.NO) }
    }
}

/** What a permission allows. All of it can be read, and an arrow shows while there is more. */
@Composable
private fun Allows(lines: List<AskLine>) {
    val colours = MaterialTheme.colorScheme
    val list = rememberLazyListState()
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(8.dp), colours.surfaceContainerLowest,
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Box {
            LazyColumn(Modifier.heightIn(max = 260.dp), list, PaddingValues(horizontal = 10.dp, vertical = 8.dp)) {
                items(lines) {
                    Text(
                        it.text, color = if (it.kind == LineKind.NAME) colours.onSurfaceVariant else Color.Unspecified,
                        fontFamily = if (it.kind == LineKind.CODE) LocalCodeFont.current else null,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
            if (list.canScrollForward) Surface(
                Modifier.align(Alignment.BottomEnd).padding(6.dp), CircleShape, colours.surfaceContainerHighest,
            ) { Icon(painterResource(R.drawable.chevron_down), "More below", Modifier.padding(4.dp).size(16.dp)) }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Actions(content: @Composable RowScope.() -> Unit) =
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { content() }

/** The way out, at the other end of the line. */
@Composable
private fun RowScope.Quiet(text: String, enabled: Boolean, onClick: () -> Unit) = TextButton(
    onClick, Modifier.weight(1f).wrapContentWidth(Alignment.End).height(BUTTON), enabled, BOX,
    ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onSurface), contentPadding = PADDING,
) { Text(text) }
