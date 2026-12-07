package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(app: App, onBack: () -> Unit) {
    val prefs = app.prefs
    var unpair by remember { mutableStateOf(false) }
    BackHandler(onBack = onBack)
    Scaffold(topBar = {
        TopAppBar(
            title = { Text("Settings") },
            navigationIcon = {
                IconButton(onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
            },
        )
    }) { inner ->
        Column(
            Modifier.padding(inner).fillMaxSize().verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Heading("Appearance")
            Choice(
                "Theme", listOf("system" to "System", "dark" to "Dark", "light" to "Light"),
                prefs.theme,
            ) { prefs.theme = it }
            Choice(
                "Palette", listOf("catppuccin" to "Catppuccin", "neutral" to "Neutral"),
                prefs.palette,
            ) { prefs.palette = it }
            Choice(
                "Accent", listOf("palette" to "Blue", "brand" to "Bunshn orange"),
                prefs.accent,
            ) { prefs.accent = it }
            Choice(
                "Text font", listOf("inter" to "Inter", "default" to "System", "serif" to "Serif", "mono" to "Mono"),
                prefs.font,
            ) { prefs.font = it }
            Choice(
                "Code font", listOf("jetbrains" to "JetBrains Mono", "system" to "System mono"),
                prefs.codeFont,
            ) { prefs.codeFont = it }
            Choice(
                "Text size", listOf(0.85f to "Small", 1f to "Normal", 1.15f to "Large", 1.3f to "Huge"),
                prefs.textScale,
            ) { prefs.textScale = it }

            Heading("Chat")
            Toggle("Show the agent's work", "Tool calls and notes between them; off shows only prompts and answers", prefs.showWork) {
                prefs.showWork = it
            }

            Heading("Notifications")
            Toggle("When a turn finishes", "Off still notifies when an agent needs your approval", prefs.notifyFinished) {
                prefs.notifyFinished = it
            }

            Heading("Voice")
            Toggle("Read replies aloud", "The answer of each turn is spoken, not the work before it", prefs.readAloud) {
                prefs.readAloud = it
            }
            Toggle("Start with the mic", "Chats open with the mic; the text box is one tap away", prefs.voiceFirst) {
                prefs.voiceFirst = it
            }
            Toggle("Send dictation at once", "Off shows the text for a check first", prefs.sendDictation) {
                prefs.sendDictation = it
            }

            Label("Tidy dictation")
            listOf(
                Triple("verbatim", "Off", "The transcript as heard"),
                Triple("clean", "Clean up", "Drop fillers and false starts, fix punctuation"),
                Triple("prompt", "Agent prompt", "Restructure into a clear instruction for an agent"),
                Triple("concise", "Concise", "Shorten while keeping the meaning"),
                Triple("custom", "Custom", "Rewrite with your own instruction"),
            ).forEach { (mode, name, hint) ->
                Row(
                    Modifier.fillMaxWidth().clickable(role = Role.RadioButton) { prefs.polish = mode },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(prefs.polish == mode, null, Modifier.padding(end = 12.dp))
                    Column {
                        Text(name)
                        Text(
                            hint, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
            if (prefs.polish == "custom") {
                OutlinedTextField(
                    prefs.polishCustom, { prefs.polishCustom = it }, Modifier.fillMaxWidth(),
                    label = { Text("Instruction") }, minLines = 2,
                )
            }
            Text(
                "A rewrite is one quick call to the thread's harness on your computer.",
                color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
            )

            Choice(
                "Microphone", listOf("auto" to "Auto", "phone" to "Phone", "wired" to "Wired", "bluetooth" to "Bluetooth"),
                prefs.mic,
            ) { prefs.mic = it }
            Text(
                "Used when it is connected; otherwise the phone picks.",
                color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
            )

            Heading("Server")
            OutlinedButton({ unpair = true }, Modifier.fillMaxWidth()) { Text("Unpair this phone") }
        }
    }
    if (unpair) {
        AlertDialog(
            onDismissRequest = { unpair = false },
            title = { Text("Unpair?") },
            text = { Text("The phone forgets the server. Pair again with a new QR code.") },
            confirmButton = {
                TextButton({
                    unpair = false
                    app.core.unpair()
                    app.keepLink()
                    onBack()
                }) { Text("Unpair") }
            },
            dismissButton = { TextButton({ unpair = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun Heading(text: String) = Text(
    text, Modifier.padding(top = 12.dp), color = MaterialTheme.colorScheme.primary,
    style = MaterialTheme.typography.titleSmall,
)

@Composable
private fun Label(text: String) = Text(text, style = MaterialTheme.typography.bodyLarge)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun <T> Choice(label: String, options: List<Pair<T, String>>, value: T, onPick: (T) -> Unit) {
    Label(label)
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        options.forEachIndexed { i, (option, name) ->
            SegmentedButton(
                selected = option == value, onClick = { onPick(option) },
                shape = SegmentedButtonDefaults.itemShape(i, options.size), icon = {},
            ) { Text(name, maxLines = 1) }
        }
    }
}

@Composable
private fun Toggle(label: String, hint: String, on: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Switch) { onChange(!on) },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Label(label)
            Text(
                hint, color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Switch(on, null)
    }
}
