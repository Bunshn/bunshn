package dev.bunshn.mobile

import android.Manifest
import android.content.Intent
import android.graphics.BitmapFactory
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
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
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.mikepenz.markdown.m3.Markdown
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.ListItem
import uniffi.bunshn_mobile_core.Picture
import uniffi.bunshn_mobile_core.Status

// Catppuccin Mocha with the Bunshn orange, as on the desktop.
private val Green = Color(0xFFA6E3A1)
private val Yellow = Color(0xFFF9E2AF)
private val Colours = darkColorScheme(
    primary = Color(0xFFFF5F3A),
    onPrimary = Color(0xFF11111B),
    background = Color(0xFF1E1E2E),
    onBackground = Color(0xFFCDD6F4),
    surface = Color(0xFF1E1E2E),
    onSurface = Color(0xFFCDD6F4),
    surfaceVariant = Color(0xFF313244),
    onSurfaceVariant = Color(0xFFA6ADC8),
    surfaceContainer = Color(0xFF181825),
    surfaceContainerHigh = Color(0xFF313244),
    outline = Color(0xFF45475A),
    error = Color(0xFFF38BA8),
)

class MainActivity : ComponentActivity() {
    private val app get() = application as App

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        handle(intent)
        setContent { MaterialTheme(colorScheme = Colours) { Root(app) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** A `bunshn://pair` link pairs; a notification opens its thread. */
    private fun handle(intent: Intent) {
        intent.dataString?.let { pair(app, it) }
        intent.getStringExtra(App.THREAD)?.let { app.core.open(it) }
    }

    override fun onStart() {
        super.onStart()
        app.visible = true
    }

    override fun onStop() {
        app.visible = false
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
    val chat = remember(version) { app.core.chat() }
    when {
        link == Link.Unpaired -> PairScreen(app, version)
        chat != null -> ChatScreen(app, chat, link, version)
        else -> ListScreen(app, link, version)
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
    Status.WORKING -> Yellow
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
                Scanner(Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(16.dp))) {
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
private fun ListScreen(app: App, link: Link, version: Int) {
    val rows = remember(version) { app.core.threads() }
    var menu by remember { mutableStateOf(false) }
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
                    Text(
                        linkWord(link), style = MaterialTheme.typography.bodySmall, maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        color = if (link == Link.Online) Green else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
            actions = {
                IconButton({ menu = true }) { Icon(Icons.Default.MoreVert, "Menu") }
                DropdownMenu(menu, { menu = false }) {
                    DropdownMenuItem({ Text("Unpair") }, {
                        menu = false
                        app.core.unpair()
                        app.keepLink()
                    })
                }
            },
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
                        TextButton({ app.core.newThread(row.like) }) { Text("New") }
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
    val core = app.core
    val scope = rememberCoroutineScope()
    var draft by rememberSaveable(chat.threadId) { mutableStateOf("") }
    var error by remember(chat.threadId) { mutableStateOf("") }
    var speakOn by rememberSaveable { mutableStateOf(false) }
    BackHandler {
        core.leave()
        app.changed()
    }

    // Read each finished reply aloud. A new turn (or leaving) cancels the reading.
    var before by remember(chat.threadId) { mutableStateOf(chat.status) }
    LaunchedEffect(chat.status, speakOn) {
        val finished = before != Status.IDLE && chat.status == Status.IDLE
        before = chat.status
        if (finished && speakOn) {
            try {
                for (text in core.speakable()) play(core.speak(text))
            } catch (e: uniffi.bunshn_mobile_core.CoreException.Failed) {
                error = e.why
            }
        }
    }

    // Follow the end of the timeline unless the user scrolled away from it.
    val list = rememberLazyListState()
    var follow by remember(chat.threadId) { mutableStateOf(true) }
    LaunchedEffect(list.isScrollInProgress) {
        if (!list.isScrollInProgress) follow = !list.canScrollForward
    }
    val count = chat.items.size + chat.live.size
    LaunchedEffect(count, chat.live.lastOrNull()?.length) {
        if (follow && count > 0) list.scrollToItem(count - 1, Int.MAX_VALUE / 2)
    }

    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = {
                    IconButton({
                        core.leave()
                        app.changed()
                    }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
                },
                title = {
                    Column {
                        Text(chat.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        val word = if (link == Link.Online) statusWord(chat.status) else linkWord(link)
                        if (word.isNotEmpty()) {
                            Text(
                                word, style = MaterialTheme.typography.bodySmall, maxLines = 1,
                                overflow = TextOverflow.Ellipsis, color = statusColour(chat.status),
                            )
                        }
                    }
                },
                actions = {
                    IconButton({ speakOn = !speakOn }) {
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
                draft, { draft = it }, chat.status != Status.IDLE,
                error.ifEmpty { chat.error },
                onSend = {
                    core.send(draft)
                    draft = ""
                    follow = true
                },
                onStop = { core.stop() },
                onClip = { pcm ->
                    scope.launch {
                        try {
                            val text = core.transcribe(pcm)
                            draft = if (draft.isBlank()) text else "${draft.trimEnd()} $text"
                            error = ""
                        } catch (e: uniffi.bunshn_mobile_core.CoreException.Failed) {
                            error = e.why
                        }
                    }
                },
            )
        },
    ) { inner ->
        LazyColumn(
            Modifier.padding(inner).fillMaxSize().padding(horizontal = 12.dp), state = list,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            items(chat.items) { ItemRow(app, it, version) }
            items(chat.live) { Markdown(it) }
        }
    }
}

@Composable
private fun ItemRow(app: App, item: Item, version: Int) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    when (item) {
        is Item.User -> Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
            Surface(
                Modifier.padding(start = 48.dp), shape = RoundedCornerShape(16.dp),
                color = MaterialTheme.colorScheme.surfaceVariant,
            ) { Text(item.text, Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) }
        }

        is Item.Assistant -> Markdown(item.text)

        is Item.Diagram -> when (val picture = remember(version, item.src) { app.core.picture(item.src) }) {
            is Picture.Ready -> {
                val bitmap = remember(item.src) {
                    BitmapFactory.decodeByteArray(picture.png, 0, picture.png.size).asImageBitmap()
                }
                Image(bitmap, "Diagram", Modifier.fillMaxWidth(), contentScale = ContentScale.FillWidth)
            }

            is Picture.Failed -> Text("Diagram: ${picture.why}", color = muted)
            Picture.Pending -> Text("Drawing the diagram…", color = muted)
        }

        is Item.Note -> Text(item.text, color = muted, fontStyle = FontStyle.Italic)

        is Item.Tool -> Text(
            item.line + if (item.running) " …" else if (item.failed) " · failed" else "",
            color = if (item.failed) MaterialTheme.colorScheme.error else muted,
            fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodySmall,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )

        is Item.Approval -> Surface(
            shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surfaceVariant,
        ) {
            Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Allow ${item.tool}?", fontWeight = FontWeight.SemiBold)
                Text(
                    item.summary, fontFamily = FontFamily.Monospace,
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

@Composable
private fun Composer(
    draft: String,
    onDraft: (String) -> Unit,
    working: Boolean,
    error: String,
    onSend: () -> Unit,
    onStop: () -> Unit,
    onClip: (ByteArray) -> Unit,
) {
    val recorder = remember { Recorder() }
    var recording by remember { mutableStateOf(false) }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { allowed ->
        if (allowed) {
            recorder.start()
            recording = true
        }
    }
    Column(
        Modifier.background(MaterialTheme.colorScheme.surfaceContainer)
            .windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
            .padding(8.dp),
    ) {
        if (error.isNotEmpty()) {
            Text(
                error, Modifier.padding(horizontal = 8.dp), color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
            )
            Spacer(Modifier.height(6.dp))
        }
        Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            OutlinedTextField(
                draft, onDraft, Modifier.weight(1f).widthIn(min = 0.dp),
                placeholder = { Text(if (recording) "Listening… tap the mic to finish" else "Message") },
                maxLines = 6, shape = RoundedCornerShape(24.dp),
            )
            IconButton({
                if (recording) {
                    recording = false
                    onClip(recorder.stop())
                } else {
                    mic.launch(Manifest.permission.RECORD_AUDIO)
                }
            }) {
                Icon(
                    painterResource(R.drawable.mic), "Dictate",
                    tint = if (recording) MaterialTheme.colorScheme.primary
                    else MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (working) {
                FilledIconButton(
                    onStop,
                    colors = IconButtonDefaults.filledIconButtonColors(MaterialTheme.colorScheme.surfaceVariant),
                ) { Icon(painterResource(R.drawable.stop), "Stop", tint = MaterialTheme.colorScheme.onSurface) }
            } else {
                FilledIconButton(onSend, enabled = draft.isNotBlank()) {
                    Icon(Icons.AutoMirrored.Filled.Send, "Send")
                }
            }
        }
    }
}
