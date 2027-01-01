package dev.bunshn.mobile

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.Link

/** What runs on the computer without asking, until the user takes it back. */
@Composable
fun AllowedPage(app: App, version: Int, onBack: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    val online = remember(version) { app.core.link() } == Link.Online
    val news = remember(version) { app.core.allowedNews() }
    var came by remember { mutableIntStateOf(0) }
    var error by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    LaunchedEffect(online, news) {
        if (online) {
            error = tried { app.core.askAllowed() }
            came++
        }
    }
    val groups = remember(version, came) { app.core.allowedPage() }
    SettingsPage("Allowed", onBack, { ComputerPicker(app, version) }) {
        Text("What runs without asking you. Take a line away and it asks again.", color = colours.onSurfaceVariant, fontSize = 13.sp)
        if (error.isNotEmpty()) ErrorNote(error)
        if (!online) Note(R.drawable.cloud_off, "${app.computerName()} is away")
        else if (groups == null && error.isEmpty()) Spinner()
        if (groups?.isEmpty() == true) Text("Nothing yet", Modifier.padding(top = 20.dp), colours.onSurfaceVariant)
        for (group in groups.orEmpty()) Group(group.title) {
            for (its in group.rows) Setting(
                its.text, hint = its.under, icon = if (its.command) R.drawable.terminal else R.drawable.wrench,
            ) {
                IconButton({
                    scope.launch {
                        error = tried { app.core.takeBackAllowed(its.id) }
                        came++
                    }
                }, enabled = online) { Icon(painterResource(R.drawable.x), "Ask again for ${its.text}") }
            }
        }
    }
}
