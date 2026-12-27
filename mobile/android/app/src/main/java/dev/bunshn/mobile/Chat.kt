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
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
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
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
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
import kotlinx.coroutines.flow.dropWhile
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import uniffi.bunshn_mobile_core.Answer
import uniffi.bunshn_mobile_core.Ask
import uniffi.bunshn_mobile_core.AskLine
import uniffi.bunshn_mobile_core.Card
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.LineKind
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Picture
import uniffi.bunshn_mobile_core.Said
import uniffi.bunshn_mobile_core.Spot
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Voice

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
    var pad by rememberSaveable(chat.key) { mutableStateOf<Long?>(null) }
    val go = { spot: Spot ->
        when (spot) {
            is Spot.File -> Peek.at(spot.path, spot.line?.toInt())
            is Spot.Change -> diff = Triple(spot.turnId, spot.title, spot.path)
            is Spot.Page -> pad = spot.id
            is Spot.Command -> commands = spot.run.toLong()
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
                for (text in core.speakable()) play(core.speak(text))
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
    if (sheet) ThreadSheet(app, chat, online, version, { diff = ALL }, { commands = ANY }, { pad = ANY }, { finding = true }) { sheet = false }
    // While it connects, what is opened waits for that.
    val away = remember(link) { if (online || link == Link.Connecting) "" else app.computerName() }
    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = {
                    IconButton(leave) { Icon(painterResource(R.drawable.arrow_left), "Back") }
                },
                title = { if (chat.title.isNotEmpty()) Title(chat) { sheet = true } },
                actions = {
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
            val strip = remember(version) { core.strip() }
            if (finding) FindBar(app, version, online, chat.error) { finding = false }
            else Column {
                strip?.let { AskStrip(app, it) }
                PointStrip(app, version, online, go)
                Composer(
                    app, chat, draft, link,
                    app.dictation.error.ifEmpty { error.ifEmpty { chat.error } },
                    onDraft = {
                        draft = it
                        core.typed(it)
                    },
                    onSend = {
                        core.send()
                        sent += 1
                    },
                )
            }
        },
    ) { inner ->
        if (chat.setup != null && chat.items.isEmpty()) Greeting(if (chat.setup?.checkout == "") "" else chat.project, Modifier.padding(inner))
        // Back from a sub-thread, its parent's chat is where it was.
        else if (chat.missing) Box(Modifier.padding(inner).fillMaxSize().padding(28.dp), Alignment.Center) {
            Text(
                "This chat is not saved on this phone. It opens when ${app.computerName()} is back.",
                color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center,
            )
        }
        else rememberSaveableStateHolder().SaveableStateProvider(chat.key) {
            Messages(app, chat, online, version, sent, Look(away, { step = it }, go) { diff = Triple(it.turnId, it.title, null) }, Modifier.padding(inner))
        }
    }
    diff?.let { (turn, title, file) -> Changes(app, chat, turn, title, file, online, version, { error = it }) { diff = null } }
    LaunchedEffect(diff) { if (diff != null) error = "" }
    commands?.let { Commands(app, chat, it, online, version) { commands = null } }
    pad?.let { ScratchpadScreen(app, chat, it, online, version) { pad = null } }
    step?.let { StepSheet(app, it, version, online) { step = null } }
    AskSheet(app, version)
}

/** All that the thread changed, from the first file on. */
private val ALL = Triple("", "Changes", null)

/** Opens what the agent did: a step by its id, a place, or the files of a turn, unless the computer is
 * `away`. */
private class Look(
    val away: String, val step: (String) -> Unit, val go: (Spot) -> Unit, val changed: (Item.Changed) -> Unit,
)

@Composable
private fun Title(chat: Chat, onOpen: () -> Unit) = Column(
    Modifier.clickable(chat.threadId.isNotEmpty(), "About this thread", Role.Button, onOpen),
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

/** Drawn from the bottom up, newest first: it opens at the latest message and stays on it while a
 * reply streams in, unless the user has scrolled up. `sent` goes up when a message is sent. */
@Composable
private fun Messages(
    app: App, chat: Chat, online: Boolean, version: Int, sent: Int, look: Look, modifier: Modifier,
) {
    var went by rememberSaveable { mutableIntStateOf(0) }
    // Each part of a long chat is a list of its own.
    key(chat.part) { Part(app, chat, online, version, sent, look, modifier, went) { went = it } }
}

/** The end of a chat or, after a search, a part before that. `went` is the last message that this went
 * to, of those that the chat was sent to. */
@Composable
private fun Part(
    app: App, chat: Chat, online: Boolean, version: Int, sent: Int, look: Look, modifier: Modifier, went: Int, onWent: (Int) -> Unit,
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
    // The list stays with the item at its bottom. A sub-thread's card moves when it starts a turn,
    // so where one is there, hold on to the next item instead.
    remember(chat.items) {
        val shown = Snapshot.withoutReadObservation { list.layoutInfo.visibleItemsInfo }
        if (shown.firstOrNull()?.key.let { it.isCard() || it == LATER }) {
            val keys = chat.items.asReversed().map { it.key }
            shown.firstOrNull { !it.key.isCard() && it.key in keys }?.let {
                // The "end" item is before them.
                list.requestScrollToItem(keys.indexOf(it.key) + 1, -it.offset)
            }
        }
    }
    Box(modifier.fillMaxSize()) { LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 14.dp), state = list,
        contentPadding = PaddingValues(top = 8.dp, bottom = 12.dp),
        reverseLayout = true, verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.Bottom),
    ) {
        // The list stays where its lowest item is: at the end, that is this one.
        item(if (chat.newer == null) "end" else LATER) {
            if (chat.newer != null && online) Box(Modifier.fillMaxWidth(), Alignment.Center) { Spinner(20.dp) }
            else if (chat.status == Status.WORKING && !inPart) Working(app)
        }
        items(chat.items.asReversed(), { it.key }) {
            val undone = Modifier.alpha(.5f).semantics(true) { stateDescription = "Rewound" }
            val mark = MaterialTheme.colorScheme.primary.copy(alpha = .1f)
            val here = if (it.key == chat.spot) Modifier.drawWithContent {
                drawContent()
                drawRoundRect(mark, cornerRadius = CornerRadius(14.dp.toPx()))
            } else Modifier
            Box(if (it.undone) here.then(undone) else here) { ItemRow(app, it.item, online, version, look, it.said) }
        }
        chat.first?.let { first ->
            item {
                LaunchedEffect(first) { app.core.earlier() }
                Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) { Spinner(20.dp) }
            }
        }
    }
        if (inPart) FilledTonalButton({ app.core.latest() }, Modifier.align(Alignment.BottomCenter).padding(bottom = 8.dp)) {
            Icon(painterResource(R.drawable.chevron_down), null, Modifier.padding(end = 6.dp).size(18.dp))
            Text("Back to latest")
        }
    }
}

/** The place of the messages behind the part that is shown. */
private const val LATER = "later"

private fun Any?.isCard() = this is String && startsWith("thread ")

@Composable
private fun Working(app: App) {
    val text by produceState(app.core.working()) {
        while (true) {
            delay(1000)
            value = app.core.working()
        }
    }
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.clearAndSetSemantics {}) { Spinner() }
        Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
    }
}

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

/** A reply as markdown: text in the reply font, code in the code font. */
@Composable
fun Reply(text: String, prefs: Prefs) {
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
            parsed(text), colors = markdownColor(codeBackground = back, inlineCodeBackground = back),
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
private fun ItemRow(app: App, item: Item, online: Boolean, version: Int, look: Look, said: Said?) {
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

        is Item.Report -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            var open by rememberSaveable { mutableStateOf(false) }
            val folds = item.text.isNotBlank()
            Row(
                Modifier.fillMaxWidth().clickable(enabled = folds) { open = !open }.padding(vertical = 2.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                if (folds) Icon(
                    painterResource(if (open) R.drawable.chevron_down else R.drawable.chevron_right),
                    if (open) "Fold" else "Show the report", Modifier.size(14.dp), tint = muted,
                )
                Icon(
                    painterResource(if (item.ok) R.drawable.circle_check else R.drawable.circle_x), null,
                    Modifier.size(16.dp),
                    tint = if (item.ok) MaterialTheme.colorScheme.secondary else MaterialTheme.colorScheme.error,
                )
                Text(
                    item.heading, Modifier.weight(1f), color = muted, style = small,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                item.threadId?.let { id ->
                    Icon(
                        painterResource(R.drawable.maximize_2), "Open sub-thread",
                        Modifier.clickable { if (!app.held()) app.core.open(id) }.padding(6.dp).size(16.dp),
                        tint = muted,
                    )
                }
            }
            if (open) {
                Reply(item.text, app.prefs)
                Attached(app, item.images, item.files)
            }
        }

        is Item.Assistant -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (item.text.isNotBlank()) Reply(item.text, app.prefs)
            Attached(app, item.images, item.files)
        }

        is Item.Html -> {
            val context = LocalContext.current
            Offer("HTML page", "Open") { openPage(context, item.src) }
        }

        is Item.Diagram -> Drawing(app, item.src, version)

        is Item.Note -> Text(item.text, color = muted, fontStyle = FontStyle.Italic)
        is Item.Memo -> MemoCard(app, item.memo, online)

        is Item.Step -> StepLine(item.verb, item.target, item.failed) { look.step(item.id) }
        is Item.Thought -> Thought(item.heading, item.text)
        is Item.Changed -> ChangedRow(item, look.away) { look.changed(item) }

        // Folded, it still names what failed and what runs.
        is Item.Run -> Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            var open by rememberSaveable { mutableStateOf(false) }
            if (item.summary.isNotEmpty()) Row(
                Modifier.fillMaxWidth().clickable { open = !open }.padding(vertical = 2.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    painterResource(if (open) R.drawable.chevron_down else R.drawable.chevron_right),
                    if (open) "Fold" else "Show the steps", Modifier.size(14.dp), tint = muted,
                )
                Text(item.summary, color = muted, style = small)
            }
            for (act in item.acts) {
                if (open || act.failed || act.running) StepLine(act.verb, act.target, act.failed) { look.step(act.id) }
            }
        }

        is Item.Place -> PlaceCard(app, item, look.away, look.go)
        is Item.SubThread -> SubThread(app, item.card, online)
        is Item.Asks -> AskBox(app, item.ask, online)
        is Item.Failed -> Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(
                painterResource(R.drawable.circle_x), null, Modifier.padding(top = 2.dp).size(16.dp),
                tint = MaterialTheme.colorScheme.error,
            )
            Column {
                Text(item.why, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
                if (item.again) Again(app, online)
            }
        }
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

/** "Ran", "cargo test"; a tap shows the rest. */
@Composable
private fun StepLine(verb: String, target: String, failed: Boolean, onOpen: () -> Unit) =
    Row(
        Modifier.fillMaxWidth().clickable(onClickLabel = "Show input and output", onClick = onOpen).padding(vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        val colour = if (failed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant
        val small = MaterialTheme.typography.bodySmall
        Text(verb, color = colour, style = small)
        Text(
            target, color = colour, style = small, fontFamily = LocalCodeFont.current,
            maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
        )
    }

/** A sub-thread's latest turn in its parent's chat: what was asked, what was done, then what it
 * does, its reply or why it failed, and what it asks. A tap opens its chat. */
@Composable
private fun SubThread(app: App, card: Card, online: Boolean) {
    val colours = MaterialTheme.colorScheme
    Surface(
        { if (!app.held()) app.core.open(card.threadId) }, Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Column {
            Row(
                Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                val mark = @Composable { icon: Int, what: String?, tint: Color ->
                    Icon(painterResource(icon), what, Modifier.size(16.dp), tint = tint)
                }
                when {
                    card.status == Status.NEEDS_YOU -> Dot()
                    card.asking > 0u -> Ring(card.asking, false)
                    card.status == Status.WORKING -> Spinner()
                    card.failed -> mark(R.drawable.circle_x, "Failed", colours.error)
                    !card.done -> mark(R.drawable.circle, null, colours.onSurfaceVariant)
                    else -> mark(R.drawable.circle_check, "Done", colours.secondary)
                }
                Text(
                    card.title, Modifier.weight(1f), fontWeight = FontWeight.Medium,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                TurnTime(app, card)
                mark(R.drawable.maximize_2, null, colours.onSurfaceVariant)
            }
            Outcome(card)
            card.ask?.let { AskBox(app, it, online, Modifier.padding(start = 8.dp, end = 8.dp, bottom = 8.dp)) }
            if (card.asking > 0u) {
                HorizontalDivider(color = colours.outlineVariant)
                Row(
                    Modifier.fillMaxWidth().clickable(onClickLabel = "Answer", role = Role.Button) { app.core.showAsk(card.threadId) }
                        .heightIn(min = 48.dp).padding(horizontal = 14.dp),
                    Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
                ) {
                    Dot()
                    Text(buildAnnotatedString {
                        withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append(card.below) }
                        withStyle(SpanStyle(colours.onSurfaceVariant)) { append(" needs you") }
                    }, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                    Text("Answer", color = colours.primary, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyMedium)
                }
            }
        }
    }
}

/** "Turn 2 · 1m 12s", counting on while the turn runs. */
@Composable
private fun TurnTime(app: App, card: Card) {
    val text by produceState(card.`when`, card) {
        value = card.`when`
        while (card.status != Status.IDLE) {
            delay(1000)
            value = app.core.turnTime(card.threadId)
        }
    }
    if (text.isNotEmpty()) Text(
        text, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
        maxLines = 1,
    )
}

/** Under a card's title. A finished reply has three lines, the question it ends with among them. */
@Composable
private fun Outcome(card: Card) {
    if (card.asked.isEmpty() && card.steps.isEmpty() && card.line.isEmpty() && card.question.isEmpty()) return
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val body = MaterialTheme.typography.bodyMedium
    Column(
        Modifier.padding(start = 14.dp, end = 14.dp, bottom = 12.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (card.asked.isNotEmpty()) Text(
            "Asked: ${card.asked}", color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        if (card.steps.isNotEmpty()) Text(card.steps, color = muted, style = small)
        // How many of the three lines the question takes.
        var asks by remember(card.question) { mutableIntStateOf(if (card.question.isEmpty()) 0 else 1) }
        // A step or a reason gets one line.
        val lines = if (card.status == Status.IDLE && !card.failed) 3 - asks else 1
        if (card.line.isNotEmpty() && lines > 0) Text(
            card.line, color = if (card.failed) colours.error else colours.onSurface, style = body,
            maxLines = lines, overflow = TextOverflow.Ellipsis,
        )
        if (card.question.isNotEmpty()) {
            // A question of more than three lines loses its start, never its end.
            var from by remember(card.question) { mutableIntStateOf(0) }
            Text(
                if (from == 0) card.question else "…" + card.question.substring(from),
                color = colours.onSurface, style = body, maxLines = 3,
                onTextLayout = {
                    val next = card.question.indexOf(' ', from + 1)
                    if (it.hasVisualOverflow && next > 0) from = next + 1
                    else asks = it.lineCount
                },
            )
        }
    }
}

private val ASK = 15.5.sp

/** What an agent asks before it goes on. */
@Composable
private fun AskBox(app: App, ask: Ask, online: Boolean, modifier: Modifier = Modifier) {
    val colours = MaterialTheme.colorScheme
    Surface(
        modifier.fillMaxWidth(), RoundedCornerShape(12.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, colours.tertiary),
    ) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (ask.title.isNotEmpty()) Text(ask.title, fontSize = ASK, fontWeight = FontWeight.Medium)
            // Its buttons come on by themselves, a moment after an answer or the sheet was in their place.
            val version = app.changes()
            var moment by remember { mutableIntStateOf(0) }
            val rest = remember(version, moment) { app.core.rest() }
            LaunchedEffect(version, moment) {
                if (rest > 0u) {
                    delay(rest.toLong())
                    moment += 1
                }
            }
            Answers(app, ask, online && rest == 0u)
        }
    }
}

/** What an agent asks, without its title, and what can be answered. Once it is `over` nothing can,
 * but what was typed stays. */
@Composable
fun Answers(app: App, ask: Ask, online: Boolean, over: Boolean = false) {
    if (ask.lines.isNotEmpty()) Allows(ask.lines)
    if (ask.closed) for (its in ask.questions) Text(its.text, style = MaterialTheme.typography.bodyMedium)
    else if (ask.questions.isNotEmpty()) Questions(app, ask, online, over)
    else if (ask.keys.isNotEmpty()) Keys(app, ask, online, over)
    else Instead(app, ask, online, over) {
        Primary("Allow once", online) { app.core.answer(ask.id, Answer.ONCE) }
        Secondary("Always allow", online) { app.core.answer(ask.id, Answer.ALWAYS) }
        Quiet("Deny", online) { app.core.answer(ask.id, Answer.NO) }
    }
}

/** Under what an agent asks: `answers`, and a field for what it should do instead. With something in
 * that, the answer is a no with those words. */
@Composable
private fun Instead(app: App, ask: Ask, online: Boolean, over: Boolean, answers: @Composable RowScope.() -> Unit) {
    val id = ask.id
    // The core keeps it, also what another device typed.
    var typed by remember(id, ask.filled) { mutableStateOf(ask.instead) }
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
        "Goes to this tool. The agent does not see it.", color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = MaterialTheme.typography.bodyMedium,
    )
    Actions {
        Primary("Allow once", online) {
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

/** Each question with its options and a field for an answer of one's own. */
@Composable
private fun Questions(app: App, ask: Ask, online: Boolean, over: Boolean) {
    // The core keeps them, also those from another device.
    var picked by remember(ask.id, ask.filled) { mutableStateOf(ask.questions.map { it.picked }) }
    var typed by remember(ask.id, ask.filled) { mutableStateOf(ask.questions.map { it.typed }) }
    fun filled() {
        app.typing(ask.id, picked.any { it.isNotEmpty() } || typed.any { it.isNotBlank() })
        app.core.fill(ask.id, picked, typed)
    }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    fun <T> List<T>.with(at: Int, value: T) = mapIndexed { i, old -> if (i == at) value else old }
    ask.questions.forEachIndexed { at, question ->
        val its = picked[at]
        Text(
            question.text, Modifier.padding(top = if (at == 0) 0.dp else 8.dp),
            fontSize = ASK, fontWeight = FontWeight.Medium,
        )
        for (option in question.options) {
            val on = option.label in its
            val pick = { _: Boolean ->
                val others = if (question.multi) its - option.label else emptyList()
                picked = picked.with(at, if (on) others else others + option.label)
                filled()
            }
            Row(
                Modifier.fillMaxWidth().toggleable(on, role = if (question.multi) Role.Checkbox else Role.RadioButton, onValueChange = pick)
                    .heightIn(min = 38.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
            ) {
                if (question.multi) Checkbox(on, null) else RadioButton(on, null)
                Text(buildAnnotatedString {
                    append(option.label)
                    if (option.about.isNotEmpty()) withStyle(SpanStyle(muted, 13.sp)) { append("   ${option.about}") }
                })
            }
        }
        if (question.other) {
            Field(
                typed[at], {
                    typed = typed.with(at, it)
                    filled()
                }, if (question.options.isEmpty()) "Answer" else "Other",
                Modifier.fillMaxWidth(),
            )
        }
    }
    if (!over) Actions {
        Primary("Submit", online && (picked.any { it.isNotEmpty() } || typed.any { it.isNotBlank() })) {
            app.answering -= ask.id
            app.core.reply(ask.id, picked, typed)
        }
        Quiet("Decline", online) { app.core.answer(ask.id, Answer.NO) }
    }
}
