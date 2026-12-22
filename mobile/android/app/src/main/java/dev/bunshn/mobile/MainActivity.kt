package dev.bunshn.mobile

import android.Manifest
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.mikepenz.markdown.m3.Markdown
import com.mikepenz.markdown.m3.markdownColor
import com.mikepenz.markdown.m3.markdownTypography
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.ListItem
import uniffi.bunshn_mobile_core.Picture
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Task
import uniffi.bunshn_mobile_core.TaskState

class MainActivity : ComponentActivity() {
    private val app get() = application as App

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Not again after a turn of the phone.
        if (savedInstanceState == null) handle(intent)
        setContent {
            // The bars' icons follow the app's theme, not the phone's.
            val dark = app.prefs.isDark()
            LaunchedEffect(dark) {
                val clear = android.graphics.Color.TRANSPARENT
                val style = if (dark) SystemBarStyle.dark(clear) else SystemBarStyle.light(clear, clear)
                enableEdgeToEdge(style, style)
            }
            BunshnTheme(app.prefs) { Root(app) }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** A `bunshn://pair` link offers to pair; a notification opens its thread. */
    private fun handle(intent: Intent) {
        intent.data?.takeIf { it.isHierarchical }?.let { app.offered = it.toString() }
        intent.getStringExtra(App.THREAD)?.let { if (!app.held()) app.core.open(it) }
    }

    override fun onStart() {
        super.onStart()
        app.visible = true
    }

    override fun onStop() {
        app.visible = false
        if (!isChangingConfigurations) {
            // Android mutes the mic of an app that is not on screen: keep what was said so far.
            app.dictation.finish(send = false)
            app.core.save()
        }
        super.onStop()
    }
}

private fun pair(app: App, text: String) {
    if (app.core.pair(text)) app.keepLink()
}

@Composable
private fun Root(app: App) {
    val version by app.version.collectAsState()
    val link = remember(version) { app.core.link() }
    val showWork = app.prefs.showWork
    val chat = remember(version, showWork) { app.core.chat(showWork) }
    var settings by rememberSaveable { mutableStateOf(false) }
    // The thread was deleted elsewhere: there is nowhere for the words to go.
    LaunchedEffect(chat == null) { if (chat == null) app.dictation.stop() }
    when {
        settings -> SettingsScreen(app) { settings = false }
        link == Link.Unpaired -> PairScreen(app, version)
        chat != null -> ChatScreen(app, chat, link, version)
        else -> ListScreen(app, link, version) { settings = true }
    }
    // Any web page can open such a link, and the server hears what is dictated: ask first.
    app.offered?.let { offered ->
        AlertDialog(
            onDismissRequest = { app.offered = null },
            title = { Text("Pair with ${Uri.parse(offered).getQueryParameter("addr") ?: "this server"}?") },
            text = if (link == Link.Unpaired) null else ({ Text("It takes the place of the server you are paired with.") }),
            confirmButton = {
                TextButton({
                    app.offered = null
                    pair(app, offered)
                }) { Text("Pair") }
            },
            dismissButton = { TextButton({ app.offered = null }) { Text("Cancel") } },
        )
    }
}

private fun linkWord(link: Link) = when (link) {
    Link.Unpaired -> "Not paired"
    Link.Connecting -> "Connecting"
    Link.Online -> "Connected"
    is Link.Offline -> "Offline: ${link.why}"
}

@Composable
private fun statusColour(status: Status) = when (status) {
    Status.IDLE -> MaterialTheme.colorScheme.onSurfaceVariant
    Status.WORKING -> MaterialTheme.colorScheme.tertiary
    Status.NEEDS_YOU -> MaterialTheme.colorScheme.primary
}

private fun statusWord(status: Status) = when (status) {
    Status.IDLE -> ""
    Status.WORKING -> "Working"
    Status.NEEDS_YOU -> "Needs you"
}

@Composable
private fun PairScreen(app: App, version: Int) {
    var scanning by rememberSaveable { mutableStateOf(false) }
    var link by rememberSaveable { mutableStateOf("") }
    val error = remember(version) { app.core.pairError() }
    val camera = rememberLauncherForActivityResult(RequestPermission()) { scanning = it }
    Scaffold { inner ->
        Column(
            Modifier.padding(inner).padding(24.dp).fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text("Pair with your computer", style = MaterialTheme.typography.headlineSmall)
            Text(
                "In Bunshn on your computer open Settings > Environments, turn on \"Allow other " +
                    "devices\" and press \"Show QR code\".",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (scanning) {
                Scanner(Modifier.fillMaxWidth().aspectRatio(1f).clip(MaterialTheme.shapes.extraLarge)) {
                    scanning = false
                    pair(app, it)
                }
                OutlinedButton({ scanning = false }, Modifier.fillMaxWidth()) { Text("Cancel") }
            } else {
                Button({ camera.launch(Manifest.permission.CAMERA) }, Modifier.fillMaxWidth()) {
                    Text("Scan QR code")
                }
                OutlinedTextField(
                    link, { link = it }, Modifier.fillMaxWidth(),
                    label = { Text("or paste the bunshn://pair link") }, maxLines = 3,
                )
                OutlinedButton({ pair(app, link); link = "" }, Modifier.fillMaxWidth(), enabled = link.isNotBlank()) {
                    Text("Pair")
                }
            }
            if (error.isNotEmpty()) Text(error, color = MaterialTheme.colorScheme.error)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ListScreen(app: App, link: Link, version: Int, onSettings: () -> Unit) {
    val rows = remember(version) { app.core.threads() }
    // Ask once the phone is paired: approvals arrive as notifications.
    val notify = rememberLauncherForActivityResult(RequestPermission()) {}
    LaunchedEffect(Unit) {
        if (Build.VERSION.SDK_INT >= 33) notify.launch(Manifest.permission.POST_NOTIFICATIONS)
    }
    Scaffold(topBar = {
        TopAppBar(
            title = {
                Column {
                    Text("Bunshn")
                    if (link != Link.Online) {
                        Text(
                            linkWord(link), style = MaterialTheme.typography.bodySmall, maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            },
            actions = { IconButton(onSettings) { Icon(Icons.Default.Settings, "Settings") } },
        )
    }) { inner ->
        if (rows.isEmpty() && link == Link.Online) {
            Text(
                "No projects on this server yet. Add one in Bunshn on your computer and it shows up here.",
                Modifier.padding(inner).padding(24.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        LazyColumn(Modifier.padding(inner).fillMaxSize()) {
            items(rows) { row ->
                when (row) {
                    is ListItem.Project -> Row(
                        Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            row.name.uppercase(), Modifier.weight(1f),
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        if (row.id.isNotEmpty()) TextButton({ app.core.newThread(row.id) }) { Text("New") }
                    }

                    is ListItem.Unsent -> Row(
                        Modifier.fillMaxWidth().clickable { app.core.openUnsent(row.key) }
                            .padding(horizontal = 16.dp, vertical = 14.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(row.text, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Icon(
                            Icons.Default.Edit, "New, not sent yet", Modifier.size(16.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }

                    is ListItem.Thread -> Row(
                        Modifier.fillMaxWidth().clickable { app.core.open(row.id) }
                            .padding(horizontal = 16.dp, vertical = 14.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(row.title, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Text(
                            statusWord(row.status), color = statusColour(row.status),
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ChatScreen(app: App, chat: Chat, link: Link, version: Int) {
    Peek.thread = chat.threadId
    Peeks(app)
    val core = app.core
    val scope = rememberCoroutineScope()
    // The core keeps what is typed, as it may change elsewhere too.
    var draft by remember(chat.key, chat.refilled) { mutableStateOf(core.text()) }
    var error by remember(chat.key) { mutableStateOf("") }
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
            try {
                for (text in core.speakable()) play(core.speak(text))
            } catch (e: uniffi.bunshn_mobile_core.CoreException.Failed) {
                error = e.why
            }
        }
    }

    // Drawn from the bottom up, newest first: the list opens at the latest message and stays
    // on it while a reply streams in, unless the user has scrolled up.
    val list = key(chat.key) { rememberLazyListState() }

    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = {
                    IconButton(leave) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
                },
                title = {
                    Column {
                        Text(chat.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        val word = if (link == Link.Online) statusWord(chat.status).ifEmpty { chat.about } else linkWord(link)
                        if (word.isNotEmpty()) {
                            Text(
                                word, style = MaterialTheme.typography.bodySmall, maxLines = 1,
                                overflow = TextOverflow.Ellipsis, color = statusColour(chat.status),
                            )
                        }
                    }
                },
                actions = {
                    IconButton({ prefs.readAloud = !speakOn }) {
                        Icon(
                            painterResource(R.drawable.speaker), "Read replies aloud",
                            tint = if (speakOn) MaterialTheme.colorScheme.primary
                            else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
            )
        },
        bottomBar = {
            Composer(
                app, chat, draft, link == Link.Online,
                app.dictation.error.ifEmpty { error.ifEmpty { chat.error } },
                onDraft = {
                    draft = it
                    core.typed(it)
                },
                onSend = {
                    core.send()
                    scope.launch { list.scrollToItem(0) }
                },
            )
        },
    ) { inner ->
        LazyColumn(
            Modifier.padding(inner).fillMaxSize().padding(horizontal = 16.dp), state = list,
            contentPadding = PaddingValues(top = 8.dp, bottom = 4.dp),
            reverseLayout = true, verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // The list stays where its lowest item is: at the end, that is this one.
            item("end") { Spacer(Modifier) }
            items(chat.items.asReversed(), { it.key }) { ItemRow(app, it.item, version) }
            chat.first?.let { first ->
                item {
                    LaunchedEffect(first) { core.earlier() }
                    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                        CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                    }
                }
            }
        }
    }
}

/** A reply as markdown: text in the text font, code in the code font. */
@Composable
private fun Reply(text: String) {
    val type = MaterialTheme.typography
    val code = type.bodyMedium.copy(fontFamily = LocalCodeFont.current)
    val back = MaterialTheme.colorScheme.surfaceContainerLowest
    Links { Markdown(
        text, colors = markdownColor(codeBackground = back, inlineCodeBackground = back),
        typography = markdownTypography(
            h1 = type.headlineSmall, h2 = type.titleLarge, h3 = type.titleMedium,
            h4 = type.titleMedium, h5 = type.titleMedium, h6 = type.titleMedium,
            code = code, inlineCode = code,
            textLink = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.primary)),
        ),
    ) }
}

@Composable
private fun ItemRow(app: App, item: Item, version: Int) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    when (item) {
        is Item.User -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
            Surface(
                Modifier.padding(start = 48.dp), shape = MaterialTheme.shapes.large,
                color = MaterialTheme.colorScheme.surfaceVariant,
            ) { Text(item.text, Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) }
        }

        is Item.Assistant -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (item.text.isNotBlank()) Reply(item.text)
            Attached(app, item.images, item.files)
        }

        is Item.Html -> Frame(Modifier.fillMaxWidth(), onClick = { Peek.html = item.src }) {
            Row(
                Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text("HTML page")
                Text("Open", color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Medium)
            }
        }

        is Item.Diagram -> Frame(Modifier.fillMaxWidth()) {
            when (val picture = remember(version, item.src) { app.core.picture(item.src) }) {
                is Picture.Ready -> {
                    val bitmap = remember(item.src) {
                        BitmapFactory.decodeByteArray(picture.png, 0, picture.png.size).asImageBitmap()
                    }
                    Image(bitmap, "Diagram", Modifier.fillMaxWidth(), contentScale = ContentScale.FillWidth)
                }

                is Picture.Failed -> FrameNote("Diagram: ${picture.why}")
                Picture.Pending -> FrameNote("Drawing the diagram…")
            }
        }

        is Item.Note -> Text(item.text, color = muted, fontStyle = FontStyle.Italic)

        is Item.Tool -> Text(
            item.line + if (item.running) " …" else if (item.failed) " · failed" else "",
            color = if (item.failed) MaterialTheme.colorScheme.error else muted,
            fontFamily = LocalCodeFont.current, style = MaterialTheme.typography.bodySmall,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )

        is Item.Approval -> Frame(Modifier.fillMaxWidth()) {
            Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Allow ${item.tool}?", fontWeight = FontWeight.SemiBold)
                Text(
                    item.summary, fontFamily = LocalCodeFont.current,
                    style = MaterialTheme.typography.bodySmall, maxLines = 14,
                    overflow = TextOverflow.Ellipsis,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button({ app.core.answer(item.id, true) }, Modifier.weight(1f)) { Text("Allow") }
                    OutlinedButton({ app.core.answer(item.id, false) }, Modifier.weight(1f)) { Text("Deny") }
                }
            }
        }
    }
}

/**
 * Above the composer: subagents still running and the agent's plan, as one piece of progress.
 * Folded, it shows the first subagent and the task in hand; the arrow shows all of both.
 */
@Composable
private fun Tracked(agents: List<String>, tasks: List<Task>) {
    if (agents.isEmpty() && tasks.isEmpty()) return
    var open by rememberSaveable { mutableStateOf(false) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val line = @Composable { icon: Int, tint: Color, text: String, colour: Color ->
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(icon), null, Modifier.size(14.dp), tint = tint)
            Spacer(Modifier.width(6.dp))
            Text(
                text, color = colour, style = MaterialTheme.typography.bodySmall,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
    }
    val primary = MaterialTheme.colorScheme.primary
    val done = tasks.count { it.state == TaskState.DONE }
    val title = listOfNotNull(
        if (agents.isNotEmpty()) "Agents ${agents.size}" else null,
        if (tasks.isNotEmpty()) "Tasks $done/${tasks.size}" else null,
    ).joinToString(" · ")
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(Modifier.fillMaxWidth().clickable { open = !open }, verticalAlignment = Alignment.CenterVertically) {
            Text(title, Modifier.weight(1f), color = muted, style = MaterialTheme.typography.labelMedium)
            IconButton({ open = !open }, Modifier.size(32.dp)) {
                Icon(
                    if (open) Icons.Default.KeyboardArrowDown else Icons.Default.KeyboardArrowUp,
                    if (open) "Fold the progress" else "Show all progress", tint = muted,
                )
            }
        }
        for (a in if (open) agents else agents.take(1)) line(R.drawable.agent, primary, "$a …", primary)
        if (tasks.isNotEmpty()) {
            val shown = if (open) tasks else listOf(tasks.firstOrNull { it.state == TaskState.ACTIVE }
                ?: tasks.first { it.state != TaskState.DONE })
            for (t in shown) when (t.state) {
                TaskState.DONE -> line(R.drawable.task_done, muted, t.text, muted)
                TaskState.ACTIVE -> line(R.drawable.task_active, primary, t.text, MaterialTheme.colorScheme.onSurface)
                TaskState.PENDING -> line(R.drawable.task_pending, muted, t.text, muted)
            }
        }
    }
}

/** The bottom of a chat: a big mic, or the text box when asked for or when there is text to check. */
@Composable
private fun Composer(
    app: App,
    chat: Chat,
    draft: String,
    online: Boolean,
    error: String,
    onDraft: (String) -> Unit,
    onSend: () -> Unit,
) {
    val dictation = app.dictation
    val recording = dictation.listening
    val busy = dictation.writing
    // A dark screen would mute the mic.
    LocalView.current.keepScreenOn = recording
    var typing by rememberSaveable { mutableStateOf(!app.prefs.voiceFirst) }
    val keyboard = LocalSoftwareKeyboardController.current
    // Dictated text shows up for a check before it is sent.
    LaunchedEffect(draft) { if (draft.isNotBlank()) typing = true }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { if (it) dictation.start() }
    val toggleMic = {
        if (recording) dictation.finish(app.prefs.sendDictation) else mic.launch(Manifest.permission.RECORD_AUDIO)
    }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val working = chat.status != Status.IDLE
    val stop = @Composable {
        FilledIconButton(
            // A new thread has no turn to stop until its first message has made it.
            { app.core.stop() }, enabled = chat.threadId.isNotEmpty(),
            colors = IconButtonDefaults.filledIconButtonColors(MaterialTheme.colorScheme.surfaceVariant),
        ) { Icon(painterResource(R.drawable.stop), "Stop", tint = MaterialTheme.colorScheme.onSurface) }
    }
    Column(
        Modifier.background(MaterialTheme.colorScheme.surfaceContainer)
            .windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
            .padding(8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Tracked(chat.agents, chat.tasks)
        if (error.isNotEmpty()) {
            Text(
                error, Modifier.padding(horizontal = 8.dp), color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        if (typing) {
            OutlinedTextField(
                draft, onDraft, Modifier.fillMaxWidth(),
                placeholder = { Text(if (recording) "Listening… tap the mic to finish" else if (busy) "Writing it down…" else "Message") },
                minLines = 3, maxLines = 10, shape = MaterialTheme.shapes.extraLarge,
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                IconButton({
                    typing = false
                    keyboard?.hide()
                }) { Icon(Icons.Default.KeyboardArrowDown, "Hide the text box", tint = muted) }
                Spacer(Modifier.weight(1f))
                IconButton(toggleMic) {
                    Icon(
                        painterResource(R.drawable.mic), "Dictate",
                        tint = if (recording) MaterialTheme.colorScheme.primary else muted,
                    )
                }
                if (working) stop() else FilledIconButton(onSend, enabled = draft.isNotBlank() && online) {
                    Icon(Icons.AutoMirrored.Filled.Send, "Send")
                }
            }
        } else {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                IconButton({ typing = true }) {
                    Icon(painterResource(R.drawable.keyboard), "Type a message", tint = muted)
                }
                Spacer(Modifier.weight(1f))
                FilledIconButton(
                    toggleMic, Modifier.size(72.dp),
                    colors = IconButtonDefaults.filledIconButtonColors(
                        if (recording) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary
                    ),
                ) { Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(34.dp)) }
                Spacer(Modifier.weight(1f))
                if (working) stop() else Spacer(Modifier.size(48.dp))
            }
            Text(
                if (recording) "Listening… tap to finish" else if (busy) "Writing it down…" else "Tap to speak",
                Modifier.fillMaxWidth(), color = muted, textAlign = TextAlign.Center,
                style = MaterialTheme.typography.bodySmall,
            )
        }
    }
}
