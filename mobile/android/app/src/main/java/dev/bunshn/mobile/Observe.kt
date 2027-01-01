package dev.bunshn.mobile

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.MaterialTheme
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The events of a thread, newest first, to read. A tap shows what went in and came out. */
@Composable
fun EventsSheet(app: App, thread: String, version: Int, online: Boolean, onClose: () -> Unit) = Sheet(onClose) { _ ->
    val colours = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.bodyMedium
    val context = LocalContext.current
    LaunchedEffect(online) { app.core.readFigures(thread) }
    val seen = remember(version) { app.core.observation(thread) }
    val text = remember(version) { app.core.eventText() }
    var open by remember { mutableStateOf("") }
    Text("Events", fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
    if (seen == null) {
        Text("Update Bunshn on your computer to see this.", color = colours.onSurfaceVariant, style = small)
        return@Sheet
    }
    LazyColumn(Modifier.fillMaxWidth().padding(top = 8.dp)) {
        items(seen.events, key = { it.id + it.threadId }) { e ->
            Column(
                Modifier.fillMaxWidth().clickable {
                    open = if (open == e.id) "" else e.id
                    if (open == e.id) app.core.openEvent(e.threadId, e.id)
                }.heightIn(min = 46.dp).padding(vertical = 6.dp),
            ) {
                Row(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                    Text(e.name, color = if (e.failed) colours.error else colours.onSurface, style = small, maxLines = 1)
                    Text(
                        e.line, Modifier.weight(1f), color = colours.onSurfaceVariant, style = small,
                        maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                    Text(e.took, color = colours.onSurfaceVariant, style = small, maxLines = 1)
                }
                Text(
                    listOf(clock(context, e.at), e.result).filter { it.isNotEmpty() }.joinToString(" · "),
                    color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
                )
                if (open == e.id) text?.takeIf { it.id == e.id }?.let {
                    for (part in listOf(it.input, it.output)) {
                        if (part.isNotEmpty()) {
                            Text(part, Modifier.padding(top = 6.dp), fontFamily = FontFamily.Monospace, fontSize = 12.sp)
                        }
                    }
                }
            }
        }
        if (seen.more) {
            item { TextButton({ app.core.earlierEvents() }) { Text("Earlier events") } }
        }
    }
}
