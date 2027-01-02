package dev.bunshn.mobile

import android.Manifest
import android.app.KeyguardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.CoreException
import uniffi.bunshn_mobile_core.Fixed
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Part
import uniffi.bunshn_mobile_core.Polish
import uniffi.bunshn_mobile_core.QuickEnd

/**
 * Dictating from the home screen. Nothing goes out without the check mark, or Send under the text;
 * where it goes is fixed with that. It belongs to the app: once confirmed it goes on without the sheet.
 */
class QuickDictation(private val app: App) {
    /** The sheet is on the screen. */
    var up = false

    /** What was said, for the user to read before it goes out, and where it will go. */
    var read by mutableStateOf<Pair<Fixed, String>?>(null)

    /** There is nothing left for the sheet to do. */
    var done by mutableStateOf(false)
        private set

    /** Where what is on its way goes. */
    var to: Fixed? = null
        private set

    /** Something said before waits for its computer. */
    val waits get() = to != null && app.dictation.writing

    fun begin() {
        read = null
        done = false
        to = null
        app.dictation.start(said = ::said)
    }

    /** The check mark: `to` is where it goes now, whatever changes. */
    fun confirm() {
        to = app.core.quickFix()
        if (to == null) return toast(NOWHERE)
        app.dictation.finish(send = true)
    }

    /** The sheet is gone. What was not confirmed is not sent, but not lost either. */
    fun left() {
        up = false
        if (app.dictation.listening) {
            to = app.core.quickFix()
            if (to == null) app.dictation.stop().also { toast(NOWHERE) } else app.dictation.finish(send = false)
        }
        read?.let { (to, text) -> keep(to, text) }
        read = null
        app.core.quickClose()
    }

    /** x: throw it away. */
    fun drop() {
        app.dictation.stop()
        app.dictation.forget()
        read = null
        done = true
    }

    private suspend fun said(pcm: ByteArray, mode: Polish, send: Boolean) = try {
        heard(pcm, mode, send)
    } finally {
        to = null
    }

    private suspend fun heard(pcm: ByteArray, mode: Polish, send: Boolean) {
        val goes = to ?: app.core.quickFix() ?: return stays(QuickEnd.Draft("It has nowhere to go", ""))
        val words = try {
            app.core.quickWords(goes, pcm, mode, app.prefs.polishCustom)
        } catch (e: CoreException) {
            stays(QuickEnd.Draft(why(e), ""))
            done = true
            return
        }
        when {
            words.isEmpty() -> {
                toast("Nothing was heard")
                done = true
            }
            send && app.prefs.sendDictation -> send(goes, words)
            up -> read = goes to words
            else -> keep(goes, words)
        }
    }

    suspend fun send(to: Fixed, words: String) {
        when (val end = app.core.quickSend(to, words)) {
            QuickEnd.Sent -> if (up) toast("Sent to ${to.name}")
            QuickEnd.Waits -> if (up) toast("Goes to ${to.name} when connected")
            is QuickEnd.Draft -> stays(end)
        }
        read = null
        done = true
    }

    /** Send what the user has read. */
    fun sendRead() {
        val (to, words) = read ?: return
        if (words.isBlank()) return
        // From here on it is sent, also without the sheet.
        read = null
        this.to = to
        app.dictation.run {
            try {
                send(to, words.trim())
            } finally {
                this.to = null
            }
        }
    }

    private fun keep(to: Fixed, words: String) {
        if (words.isBlank()) return
        (app.core.quickKeep(to, words) as? QuickEnd.Draft)?.let(::stays)
    }

    /** It was not sent: show it to the user, or tell them that it waits. */
    private fun stays(end: QuickEnd.Draft) {
        if (end.key.isNotEmpty() && !app.visible) app.core.openUnsent(end.key)
        if (!up && !app.visible) return app.notSent(end.why)
        toast("Not sent: ${end.why.replaceFirstChar(Char::lowercase)}")
        if (up) app.startActivity(Intent(app, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    private fun toast(text: String) = Toast.makeText(app, text, Toast.LENGTH_LONG).show()

    private companion object {
        const val NOWHERE = "Your computer has not said yet where this can go"
    }
}

/** The sheet that the widget's mic opens over the home screen. Not for other apps, and what an intent
 * brings is not looked at. */
class QuickActivity : ComponentActivity() {
    private val app get() = application as App
    private var begun = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val may = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        if (app.core.link() == Link.Unpaired || !may) {
            startActivity(Intent(this, MainActivity::class.java).putExtra(App.MIC, !may).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            return finish()
        }
        val waits = app.quick.waits
        if (!waits && app.busy()) return finish()
        // Nothing may lie over it that says something else than it does.
        window.decorView.filterTouchesWhenObscured = true
        app.core.wake()
        if (!waits) app.core.quickOpen()
        show(app.prefs) { QuickSheet(app, waits, ::finish) }
    }

    override fun onResume() {
        super.onResume()
        // Behind the lock screen nobody has seen it yet.
        if (begun || isFinishing || getSystemService(KeyguardManager::class.java).isKeyguardLocked) return
        begun = true
        app.quick.up = true
        // It holds the process while the words wait. After a restart of the phone nothing has started it.
        app.keepLink()
        if (!app.quick.waits) app.quick.begin()
    }

    override fun onStop() {
        super.onStop()
        if (begun) app.quick.left()
        finish()
    }
}

/** `late`: it was closed over something that still waits. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun QuickSheet(app: App, late: Boolean, close: () -> Unit) {
    val quick = app.quick
    val dictation = app.dictation
    val colours = MaterialTheme.colorScheme
    val version = app.changes()
    val to = remember(version) { if (late) null else app.core.quick() }
    val online = remember(version) { app.core.link() == Link.Online }
    val hold = remember(version) { app.core.hold() }
    LocalView.current.keepScreenOn = dictation.listening
    LaunchedEffect(quick.done) { if (quick.done) close() }
    // Nothing of a recording that is not confirmed goes out; one that is goes on without the sheet.
    val leave = {
        if (dictation.listening) quick.drop() else close()
    }
    BackHandler(onBack = leave)
    var places by remember { mutableStateOf(false) }
    var agents by remember { mutableStateOf(false) }
    Box(
        Modifier.fillMaxSize().background(Color.Black.copy(alpha = .5f))
            .clickable(remember { MutableInteractionSource() }, null, onClick = leave),
        Alignment.BottomCenter,
    ) {
        Surface(
            Modifier.statusBarsPadding().fillMaxWidth().clickable(remember { MutableInteractionSource() }, null) {},
            RoundedCornerShape(topStart = 22.dp, topEnd = 22.dp), colours.surfaceContainer, colours.onSurface,
        ) {
            Column(
                Modifier.navigationBarsPadding().imePadding().verticalScroll(rememberScrollState())
                    .padding(start = 16.dp, end = 16.dp, top = 10.dp, bottom = 20.dp),
                Arrangement.spacedBy(12.dp),
            ) {
                Box(Modifier.align(Alignment.CenterHorizontally).size(36.dp, 4.dp).background(colours.outline, CircleShape))
                val fixed = quick.read != null || dictation.writing
                val there = to?.orchestrator.orEmpty()
                Text(
                    when {
                        late -> "To ${quick.to?.name.orEmpty()}"
                        to == null -> "One moment"
                        there.isEmpty() -> "New thread"
                        else -> "To $there"
                    },
                    fontSize = 19.sp, fontWeight = FontWeight.SemiBold,
                )
                if (to != null) {
                    FlowRow(Modifier, Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
                        if (there.isNotEmpty()) Chip(R.drawable.layers, "Goes to", "$there · ${to.computerName}", !fixed) { places = true }
                        else {
                            Chip(R.drawable.folder, "Project", to.project, !fixed) { places = true }
                            Chip(mark(to.harness), "Agent", to.agent, !fixed) { agents = true }
                        }
                    }
                    val reach = if (to.reachesAll) "Reaches all projects there" else if (there.isEmpty()) to.computerName else ""
                    val may = if (to.mode == "Default") "Default permissions" else "Permissions: ${to.mode}"
                    Text(
                        listOf(reach, may).filter { it.isNotEmpty() }.joinToString(" · "),
                        color = colours.onSurfaceVariant, fontSize = 14.sp,
                    )
                }
                // It may only have to connect again.
                var away by remember { mutableStateOf(false) }
                LaunchedEffect(online) {
                    away = false
                    delay(3000)
                    away = !online
                }
                if (away) Note(R.drawable.cloud_off, "${app.computerName()} is away. What you say waits on this phone for it.")
                ErrorNote(dictation.error)
                val text = quick.read
                when {
                    text != null -> {
                        Field(
                            text.second, { quick.read = text.first to it }, "Message", Modifier.fillMaxWidth().heightIn(max = 260.dp),
                        )
                        Row(Modifier.align(Alignment.End), Arrangement.spacedBy(8.dp)) {
                            TextButton(quick::drop) { Text("Throw away") }
                            Button(quick::sendRead, enabled = text.second.isNotBlank() && !dictation.writing) { Text("Send") }
                        }
                    }
                    dictation.listening -> Recording(dictation, quick::drop, onDone = quick::confirm)
                    dictation.writing -> WritingDown(dictation, hold, quick::drop)
                }
            }
        }
    }
    if (places) Sheet({ places = false }) { hide ->
        LazyColumn {
            items(app.core.quickPlaces()) {
                Pickable(it.name, it.on) {
                    app.core.quickPlace(it.id)
                    hide()
                }
            }
        }
    }
    if (agents) {
        LaunchedEffect(online) { app.core.askPicks(Part.HARNESS) }
        Sheet({ agents = false }) { Agent(app) }
    }
}
