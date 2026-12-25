package dev.bunshn.mobile

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalUriHandler
import uniffi.bunshn_mobile_core.UpdateButton
import uniffi.bunshn_mobile_core.UpdateNote

/** Updating the computer from the phone: what there is, and its buttons. */
@Composable
fun UpdateLine(app: App, note: UpdateNote) {
    val web = LocalUriHandler.current
    var asked by remember { mutableStateOf<UpdateButton?>(null) }
    fun use(button: UpdateButton) {
        val url = button.url
        if (url != null) web.openUri(url) else app.core.updateComputer(button.label, button.confirm)
    }
    Note(R.drawable.laptop, note.text) {
        for (button in note.buttons) {
            TextButton({ if (button.confirm != null) asked = button else use(button) }) { Text(button.label) }
        }
    }
    // What it would stop changed since the user agreed: ask once more.
    LaunchedEffect(note.askAgain) {
        note.askAgain?.let {
            asked = it
            app.core.updateAskedAgain()
        }
    }
    asked?.let { button ->
        AlertDialog(
            { asked = null },
            title = { Text("${button.label}?") }, text = { Text(button.confirm ?: "") },
            confirmButton = {
                TextButton({
                    asked = null
                    use(button)
                }) { Text(button.label) }
            },
            dismissButton = { TextButton({ asked = null }) { Text("Not now") } },
        )
    }
}
