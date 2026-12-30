package dev.bunshn.mobile

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import uniffi.bunshn_mobile_core.PlayState
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch

/** The play button of a code block, by its language and its code. None outside of [Playable]. */
val LocalPlay = compositionLocalOf<(@Composable (String, String) -> Unit)?> { null }

/** The shell blocks in `content`, a finished reply, can be run in `thread`. `onRan` shows a command. */
@Composable
fun Playable(
    app: App, thread: String, online: Boolean, version: Int, onRan: (String, Long) -> Unit, content: @Composable () -> Unit,
) = CompositionLocalProvider(
    LocalPlay provides { language, code -> PlayButton(app, thread, language, code, online, version, onRan) },
    content = content,
)

/** Always asks once, showing what will run: a tap by mistake is easy. */
@Composable
private fun PlayButton(
    app: App, thread: String, language: String, code: String, online: Boolean, version: Int, onRan: (String, Long) -> Unit,
) {
    val play = remember(version, thread, language, code) { app.core.play(thread, language, code) } ?: return
    val colours = MaterialTheme.colorScheme
    val scope = rememberCoroutineScope()
    var asks by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    val state = play.state
    when (state) {
        is PlayState.Running -> "running"
        is PlayState.Done -> "done"
        is PlayState.Failed -> "failed (${state.code})"
        is PlayState.Ready -> null
    }?.let {
        Text(it, color = if (state is PlayState.Failed) colours.error else colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
    }
    IconButton(
        {
            // One that runs is only shown.
            if (state is PlayState.Running) onRan(thread, state.run.toLong()) else asks = true
        },
        Modifier.size(40.dp), enabled = online,
    ) { Icon(painterResource(R.drawable.play), "Run", Modifier.size(16.dp)) }
    if (asks) AlertDialog(
        onDismissRequest = { asks = false },
        title = { Text("Run this ${play.kind}?") },
        text = {
            Box(Modifier.heightIn(max = 320.dp).verticalScroll(rememberScrollState())) {
                Row(Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.Top) {
                    Text(play.shown, style = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current), softWrap = false)
                }
            }
        },
        confirmButton = {
            TextButton({
                asks = false
                scope.launch {
                    try {
                        onRan(thread, app.core.runScript(thread, language, code).toLong())
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        error = why(e)
                    }
                }
            }, enabled = online) { Text("Run") }
        },
        dismissButton = { TextButton({ asks = false }) { Text("Cancel") } },
    )
    if (error.isNotEmpty()) AlertDialog(
        onDismissRequest = { error = "" },
        text = { Text(error) },
        confirmButton = { TextButton({ error = "" }) { Text("OK") } },
    )
}
