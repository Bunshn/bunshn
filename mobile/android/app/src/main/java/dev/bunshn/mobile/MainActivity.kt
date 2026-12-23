package dev.bunshn.mobile

import android.Manifest
import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.pairAddress

class MainActivity : ComponentActivity() {
    private val app get() = application as App

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Not again after a turn of the phone.
        if (savedInstanceState == null) handle(intent)
        show(app.prefs) { Root(app) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    /** A `bunshn://pair` link offers to pair; a notification opens its thread. */
    private fun handle(intent: Intent) {
        intent.data?.toString()?.let {
            if (pairAddress(it) != null) app.offered = it
            else Toast.makeText(this, "That pairing link is broken", Toast.LENGTH_SHORT).show()
        }
        intent.getStringExtra(App.THREAD)?.let { if (!app.held()) app.core.open(it) }
    }

    override fun onStart() {
        super.onStart()
        app.visible = true
        app.core.wake()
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
    val version by app.version.collectAsState()
    val link = remember(version) { app.core.link() }
    // Also after a first pairing that failed.
    LaunchedEffect(link == Link.Unpaired) { app.keepLink() }
    val showWork = app.prefs.showWork
    val chat = remember(version, showWork) { app.core.chat(showWork) }
    var settings by rememberSaveable { mutableStateOf(false) }
    // Back from a chat, the list is where it was.
    val screens = rememberSaveableStateHolder()
    // The thread was deleted elsewhere: there is nowhere for the words to go.
    LaunchedEffect(chat == null) { if (chat == null) app.dictation.stop() }
    when {
        settings -> SettingsScreen(app, link) { settings = false }
        link == Link.Unpaired -> PairScreen(app, version)
        chat != null -> ChatScreen(app, chat, link, version)
        else -> screens.SaveableStateProvider("threads") {
            ThreadsScreen(app, link, version) { settings = true }
        }
    }
    // Any web page can open such a link, and the server hears what is dictated: ask first.
    app.offered?.let { offered ->
        AlertDialog(
            onDismissRequest = { app.offered = null },
            title = { Text("Pair with ${pairAddress(offered)}?") },
            text = if (link == Link.Unpaired) null else ({ Text("It takes the place of the computer you are paired with.") }),
            confirmButton = {
                TextButton({
                    app.offered = null
                    app.core.pair(offered)
                }) { Text("Pair") }
            },
            dismissButton = { TextButton({ app.offered = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun PairScreen(app: App, version: Int) {
    var scanning by rememberSaveable { mutableStateOf(false) }
    var link by rememberSaveable { mutableStateOf("") }
    val error = remember(version) { app.core.pairError() }
    fun noCamera() =
        Toast.makeText(app, "The camera cannot be used. Paste the link instead.", Toast.LENGTH_LONG).show()
    val camera = rememberLauncherForActivityResult(RequestPermission()) {
        scanning = it
        if (!it) noCamera()
    }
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
                    if (it == null) noCamera() else app.core.pair(it)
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
                OutlinedButton({ app.core.pair(link); link = "" }, Modifier.fillMaxWidth(), enabled = link.isNotBlank()) {
                    Text("Pair")
                }
            }
            ErrorNote(error)
        }
    }
}

