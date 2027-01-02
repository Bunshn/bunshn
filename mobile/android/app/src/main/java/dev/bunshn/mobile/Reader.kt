package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.supervisorScope
import uniffi.bunshn_mobile_core.Aloud
import uniffi.bunshn_mobile_core.Audio
import uniffi.bunshn_mobile_core.Voice

/** Reads the replies of the open chat aloud, whichever page is on the screen. The core says what comes
 * next; a new message does not end it, and while the user speaks it waits. */
class Reader(private val app: App) {
    private val scope = MainScope()
    private var job: Job? = null

    /** What is read, null for nothing. */
    var now by mutableStateOf<Aloud?>(null)
        private set
    var paused by mutableStateOf(false)
    var error by mutableStateOf("")

    private val quiet get() = paused || app.dictation.listening

    /** Something has changed: there may be a new reply, or nothing to read any more. */
    fun look() {
        now = app.core.aloud(app.prefs.readAloud)
        // It may have ended before it was put into `job`.
        if (now != null && job?.isActive != true) job = scope.launch(start = CoroutineStart.UNDISPATCHED) { run() }
    }

    fun skip() {
        paused = false
        app.core.aloudSkip()
        look()
    }

    fun stop() {
        app.core.aloudStop()
        look()
    }

    private suspend fun run() {
        app.speaking++
        error = ""
        try {
            val voice = app.core.voice()
            // Not downloaded unasked; while it arrives, nothing is read.
            if (voice is Voice.Missing) app.askVoice()
            if (voice == Voice.Ready) supervisorScope { read() }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = why(e)
        } finally {
            app.core.aloudStop()
            now = null
            paused = false
            app.speaking--
            app.update.later()
        }
    }

    private suspend fun CoroutineScope.read() {
        // The sentence that is heard, and the one after it.
        val ready = mutableMapOf<String, Deferred<Audio>>()
        val get = { text: String -> ready.getOrPut(text) { async { app.core.speak(text) } } }
        while (now != null) {
            snapshotFlow { now == null || !quiet }.first { it }
            ducked(app) {
                while (!quiet) {
                    val its = now ?: break
                    val audio = get(its.say).await()
                    if (its.next.isNotEmpty()) get(its.next)
                    ready.keys.retainAll(setOf(its.say, its.next))
                    if (heard(its, audio)) app.core.aloudHeard(its.id)
                    look()
                }
            }
        }
        ready.values.forEach { it.cancel() }
    }

    /** False when it was not read to its end: after a pause it begins anew. */
    private suspend fun heard(its: Aloud, audio: Audio) = coroutineScope {
        val player = launch { play(audio) }
        val guard = launch {
            snapshotFlow { quiet || now?.id != its.id }.first { it }
            player.cancel()
        }
        player.join()
        guard.cancel()
        !player.isCancelled
    }
}

/** What is read aloud, and what can be done about it. */
@Composable
fun ReadingBar(app: App) {
    val reader = app.reader
    val now = reader.now ?: return
    val colours = MaterialTheme.colorScheme
    val waits = reader.paused || app.dictation.listening
    Surface(
        Modifier.fillMaxWidth(), RoundedCornerShape(14.dp), colours.surfaceContainer, colours.onSurfaceVariant,
        border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Row(Modifier.padding(start = 4.dp).heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton({ reader.paused = !reader.paused }, Modifier.size(44.dp), !app.dictation.listening) {
                Icon(
                    painterResource(if (waits) R.drawable.play else R.drawable.pause), if (waits) "Go on reading" else "Pause reading",
                    Modifier.size(18.dp), tint = colours.primary,
                )
            }
            Text(
                now.say, Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (now.more > 0u) TextButton(reader::skip) { Text("${now.more} more") }
            IconButton(reader::stop, Modifier.size(44.dp)) {
                Icon(painterResource(R.drawable.x), "Stop reading", Modifier.size(16.dp))
            }
        }
    }
}

/** Switches reading aloud on or off for the open chat. */
@Composable
fun AloudSwitch(app: App, size: Modifier) {
    val on = app.aloud
    IconButton({ app.readAloud(!on, { app.core.readAloud(it) }) { app.reader.error = it } }, size) {
        Icon(
            painterResource(if (on) R.drawable.volume_2 else R.drawable.volume_x),
            if (on) "Replies are read aloud" else "Read replies aloud",
            tint = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
