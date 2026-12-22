package dev.bunshn.mobile

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Status
import uniffi.bunshn_mobile_core.Task
import uniffi.bunshn_mobile_core.TaskState

/** What the agent is on: its subagents, and the task in hand of its plan. A tap shows all of both. */
@Composable
private fun Progress(agents: List<String>, tasks: List<Task>) {
    if (agents.isEmpty() && tasks.isEmpty()) return
    var open by rememberSaveable { mutableStateOf(false) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val line = @Composable { icon: Int, text: String, now: Boolean, count: String ->
        Row(
            Modifier.heightIn(min = 26.dp).padding(horizontal = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            val style = MaterialTheme.typography.bodyMedium
            Icon(painterResource(icon), null, Modifier.size(16.dp), tint = muted)
            Text(
                text, Modifier.weight(1f), if (now) MaterialTheme.colorScheme.onSurface else muted, style = style,
                fontWeight = if (now) FontWeight.Medium else null, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            Text(count, color = muted, style = style)
        }
    }
    Column(Modifier.fillMaxWidth().clickable(onClickLabel = if (open) "Show less" else "Show all") { open = !open }) {
        for ((i, agent) in (if (open) agents else agents.take(1)).withIndex()) {
            line(R.drawable.bot, agent, true, if (i == 0 && agents.size > 1) "${agents.size}" else "")
        }
        if (tasks.isEmpty()) return@Column
        val count = "${tasks.count { it.state == TaskState.DONE }}/${tasks.size}"
        if (!open) {
            val now = tasks.firstOrNull { it.state == TaskState.ACTIVE } ?: tasks.first { it.state != TaskState.DONE }
            line(R.drawable.layers, now.text, true, count)
        } else for ((i, task) in tasks.withIndex()) {
            val icon = when (task.state) {
                TaskState.DONE -> R.drawable.circle_check
                TaskState.ACTIVE -> R.drawable.circle_dot
                TaskState.PENDING -> R.drawable.circle
            }
            line(icon, task.text, task.state == TaskState.ACTIVE, if (i == 0) count else "")
        }
    }
}

/** The bottom of a chat: a big mic, or the text box when asked for or when there is text to check. */
@Composable
fun Composer(
    app: App,
    chat: Chat,
    draft: String,
    link: Link,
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
        Modifier.windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
            .padding(8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Progress(chat.agents, chat.tasks)
        LinkNote(link)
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
                }) { Icon(painterResource(R.drawable.chevron_down), "Hide the text box", tint = muted) }
                Spacer(Modifier.weight(1f))
                IconButton(toggleMic) {
                    Icon(
                        painterResource(R.drawable.mic), "Dictate",
                        tint = if (recording) MaterialTheme.colorScheme.primary else muted,
                    )
                }
                if (working) stop() else FilledIconButton(onSend, enabled = draft.isNotBlank() && link == Link.Online) {
                    Icon(painterResource(R.drawable.arrow_up), "Send")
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
