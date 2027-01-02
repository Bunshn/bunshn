package dev.bunshn.mobile

import android.Manifest
import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.pairAddress

class MainActivity : ComponentActivity() {
    private val app get() = application as App
    val picker = Picker(this)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        picker.restore(savedInstanceState)
        // Not again after a turn of the phone.
        if (savedInstanceState == null) handle(intent)
        show(app.prefs) { Root(app) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        picker.save(outState)
    }

    /** A `bunshn://pair` link offers to pair; a notification opens its thread, or what it asks; what is
      * shared waits for the user to say where it goes. */
    private fun handle(intent: Intent) {
        if (intent.action == Intent.ACTION_SEND || intent.action == Intent.ACTION_SEND_MULTIPLE) {
            // Back from the list of recent apps, it is an old one.
            if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY == 0) app.offer(intent)
            return
        }
        intent.data?.takeIf { it.scheme != App.OPEN }?.toString()?.let {
            if (pairAddress(it) != null) app.offered = it
            else Toast.makeText(this, "That pairing link is broken", Toast.LENGTH_SHORT).show()
        }
        if (intent.getBooleanExtra(App.MIC, false)) requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 0)
        val (computer, thread, ask) = listOf(App.COMPUTER, App.THREAD, App.ASK).map(intent::getStringExtra)
        if (computer != null || thread != null) app.openThread(computer, thread, ask)
    }

    override fun onStart() {
        super.onStart()
        app.visible = true
        app.core.shown(true)
        app.core.wake()
        app.update.opened()
    }

    override fun onResume() {
        super.onResume()
        app.update.resumed()
    }

    override fun onStop() {
        app.visible = false
        if (!isChangingConfigurations) {
            app.core.shown(false)
            // Android mutes the mic of an app that is not on screen: keep what was said so far.
            if (!app.quick.up) app.dictation.finish(send = false)
            app.core.save()
            app.update.later()
        }
        super.onStop()
    }
}

/** Fills the window with `content` in the look the user picked. */
fun ComponentActivity.show(prefs: Prefs, content: @Composable () -> Unit) = setContent {
    // The bars' icons follow the app's theme, not the phone's.
    val dark = prefs.isDark()
    LaunchedEffect(dark) {
        val clear = android.graphics.Color.TRANSPARENT
        val style = if (dark) SystemBarStyle.dark(clear) else SystemBarStyle.light(clear, clear)
        enableEdgeToEdge(style, style)
    }
    BunshnTheme(prefs, content)
}

@Composable
private fun Root(app: App) {
    val version = app.changes()
    val link = remember(version) { app.core.link() }
    // Before the chat below asks for a picture.
    val dark = app.prefs.isDark()
    remember(app.prefs.palette, dark) { app.core.diagramLook(app.prefs.palette, dark); dark }
    // Also after a first pairing that failed.
    LaunchedEffect(link == Link.Unpaired) { app.keepLink() }
    val detail = app.prefs.shows()
    val chat = remember(version, detail) { app.core.chat(detail) }
    val aloud = remember(version, app.prefs.readAloud) { app.core.readsAloud(app.prefs.readAloud) }
    // It goes with each message.
    LaunchedEffect(detail, aloud) {
        app.aloud = aloud
        app.core.readsAs(detail, aloud)
    }
    LaunchedEffect(version, aloud) { app.reader.look() }
    var settings by rememberSaveable { mutableStateOf(false) }
    var search by rememberSaveable { mutableStateOf(false) }
    var automations by rememberSaveable { mutableStateOf(false) }
    var today by rememberSaveable { mutableStateOf(false) }
    // Back from a chat, the list is where it was.
    val screens = rememberSaveableStateHolder()
    val open by rememberUpdatedState(chat)
    val pager = rememberPagerState { pages(open) }
    // The list is where the user says what another app's files are for.
    LaunchedEffect(app.shared) {
        if (app.shared != null) {
            settings = false
            screens.removeState("settings")
            search = false
            automations = false
            today = false
            app.news.open = false
        }
    }
    // The thread was deleted elsewhere: there is nowhere for the words to go.
    LaunchedEffect(chat == null) { if (chat == null) app.dictation.stop() }
    // A pairing that worked closes its screen; one that did not says why there.
    LaunchedEffect(version, app.sent) {
        if (app.sent && !app.core.trying()) {
            app.sent = false
            if (app.core.pairError().isEmpty()) app.pairing = false
        }
    }
    when {
        app.pairing || link == Link.Unpaired -> PairScreen(app, version)
        app.news.open -> app.news.Screen()
        // Its page is still there after What's new and after pairing.
        settings -> screens.SaveableStateProvider("settings") {
            SettingsScreen(app, version) {
                settings = false
                screens.removeState("settings")
            }
        }
        else -> screens.SaveableStateProvider("pages") {
            Pages(app, pager, chat, link, version) { version ->
                when {
                    // Back from a chat, what was found is still there.
                    search -> screens.SaveableStateProvider("search") {
                        SearchScreen(app, version) {
                            search = false
                            screens.removeState("search")
                        }
                    }
                    automations -> AutomationsScreen(app, link, version, null) { automations = false }
                    today -> screens.SaveableStateProvider("today") {
                        TodayScreen(app, version) {
                            today = false
                            screens.removeState("today")
                        }
                    }
                    else -> screens.SaveableStateProvider("threads") {
                        ThreadsScreen(app, link, version, { search = true }, { automations = true }, { today = true }) { settings = true }
                    }
                }
            }
        }
    }
    app.update.Dialogs()
    val unnamed = remember(version) { app.core.unnamed() }
    if (unnamed != null && !app.pairing) key(unnamed.id) {
        Rename(
            "", { app.core.keepName() }, empty = true, title = "Name this computer", hint = unnamed.name,
            // A tap beside it must not lose the only time the phone asks.
            confirm = "Save", cancel = "Skip", outside = false,
        ) { app.core.renameComputer(unnamed.id, it) }
    }
    // Any web page can open such a link, and the server hears what is dictated: ask first.
    app.offered?.let { offered ->
        AlertDialog(
            onDismissRequest = { app.offered = null },
            title = { Text("Pair with ${pairAddress(offered)}?") },
            confirmButton = {
                TextButton({
                    app.offered = null
                    if (!app.busy()) app.pair(offered)
                }) { Text("Pair") }
            },
            dismissButton = { TextButton({ app.offered = null }) { Text("Cancel") } },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PairScreen(app: App, version: Int) {
    var scanning by rememberSaveable { mutableStateOf(false) }
    var link by rememberSaveable { mutableStateOf("") }
    Holds(link.isNotBlank())
    val error = remember(version) { app.core.pairError() }
    val trying = remember(version) { app.core.trying() }
    val others = remember(version) { app.core.computers().isNotEmpty() }
    // Back to the computer in use, once the code is no longer on its way.
    fun back() {
        app.pairing = false
        app.sent = false
    }
    BackHandler(others) { if (!trying) back() }
    fun noCamera() =
        Toast.makeText(app, "The camera cannot be used. Paste the link instead.", Toast.LENGTH_LONG).show()
    val camera = rememberLauncherForActivityResult(RequestPermission()) {
        scanning = it
        if (!it) noCamera()
    }
    Scaffold(topBar = {
        if (others) TopAppBar(
            { Text("Add computer") },
            navigationIcon = {
                IconButton(::back, enabled = !trying) { Icon(painterResource(R.drawable.arrow_left), "Back") }
            },
        )
    }) { inner ->
        Column(
            Modifier.padding(inner).padding(24.dp).fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (!others) Text("Pair with your computer", style = MaterialTheme.typography.headlineSmall)
            Text(
                // The desktop's settings are renamed: both names, as the two apps update apart.
                "In Bunshn on your computer open Settings > Environments (or This computer), turn on " +
                    "\"Allow other devices\" and press \"Show code\".",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (trying) {
                Box(Modifier.fillMaxWidth(), Alignment.Center) { Spinner(24.dp) }
            } else if (scanning) {
                Scanner(Modifier.fillMaxWidth().aspectRatio(1f).clip(MaterialTheme.shapes.extraLarge)) {
                    scanning = false
                    if (it == null) noCamera() else app.pair(it)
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
                OutlinedButton({ app.pair(link); link = "" }, Modifier.fillMaxWidth(), enabled = link.isNotBlank()) {
                    Text("Pair")
                }
            }
            ErrorNote(error)
        }
    }
}

