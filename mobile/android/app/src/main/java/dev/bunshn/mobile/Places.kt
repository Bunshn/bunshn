package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.CommandIs
import uniffi.bunshn_mobile_core.Item
import uniffi.bunshn_mobile_core.Pointing
import uniffi.bunshn_mobile_core.Spot

private fun Spot.icon() = when (this) {
    is Spot.File -> R.drawable.file_text
    is Spot.Change -> R.drawable.file_diff
    is Spot.Page -> R.drawable.sticky_note
    is Spot.Command -> R.drawable.terminal
}

/** Something the agent showed, started or wrote on. Without the computer (`away`) only a page opens,
 * as this phone may have kept it. */
@Composable
fun PlaceCard(app: App, item: Item.Place, away: String, onOpen: (Spot) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val spot = item.spot
    val opens = away.isEmpty() || spot is Spot.Page
    // How long it runs is said in minutes.
    val line by produceState(item.line, item) {
        value = item.line
        while (spot is Spot.Command && item.`is` == CommandIs.RUNNING) {
            delay(30_000)
            value = app.core.commandLine(spot.run) ?: value
        }
    }
    Column {
        Frame(Modifier.fillMaxWidth(), if (opens) ({ onOpen(spot) }) else null) {
            Row(Modifier.padding(14.dp, 11.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically) {
                val tint = when (item.`is`) {
                    CommandIs.RUNNING -> colours.secondary
                    CommandIs.FAILED -> colours.error
                    else -> colours.onSurfaceVariant
                }
                Icon(painterResource(spot.icon()), null, Modifier.size(18.dp), tint = tint)
                Column(Modifier.weight(1f)) {
                    Text(
                        item.title, fontFamily = if (spot is Spot.Page) null else LocalCodeFont.current,
                        fontWeight = if (spot is Spot.Page) FontWeight.Medium else null, maxLines = 1,
                        // The end of a path says the most.
                        overflow = if (spot is Spot.File || spot is Spot.Change) TextOverflow.StartEllipsis else TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Text(
                        line, color = if (item.written) colours.primary else colours.onSurfaceVariant, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
                if (opens) Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(16.dp), tint = colours.onSurfaceVariant)
            }
        }
        if (!opens) Text(
            "Opens when $away is back", Modifier.padding(start = 44.dp, top = 6.dp), color = colours.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
    }
}

/** Above the message box: what the agent shows now. It waits while the user dictates. With the
 * setting for it, it opens by itself instead, unless the user is at something. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun PointStrip(app: App, version: Int, online: Boolean, onOpen: (Spot) -> Unit) {
    val its: Pointing? = remember(version) { app.core.pointed() }
    // Sheets, menus and dialogs have a window of their own, and so has a locked phone.
    val busy = app.dictation.listening || WindowInsets.isImeVisible || !LocalWindowInfo.current.isWindowFocused
    val free by rememberUpdatedState(!busy)
    var tried by remember { mutableStateOf<UInt?>(null) }
    val open = { it: Pointing ->
        app.core.pointAway(it.nth)
        onOpen(it.spot)
    }
    val opens = its != null && its.live && app.prefs.openShown && its.nth != tried && !busy
    LaunchedEffect(its?.nth) {
        if (its == null) return@LaunchedEffect
        // Of several in a row only the last.
        delay(600)
        if (its.live && app.prefs.openShown && free && app.visible) open(its)
        tried = its.nth
    }
    if (its == null || opens || app.dictation.listening) return
    val colours = MaterialTheme.colorScheme
    Surface(
        Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp), RoundedCornerShape(14.dp), colours.surfaceContainer,
        border = BorderStroke(1.dp, colours.primary),
    ) {
        Row(
            Modifier.padding(start = 14.dp, end = 4.dp, top = 9.dp, bottom = 9.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
        ) {
            Icon(painterResource(its.spot.icon()), null, Modifier.size(18.dp), tint = colours.primary)
            Column(Modifier.weight(1f)) {
                Text(its.says, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyMedium)
                Text(
                    its.what, color = colours.onSurfaceVariant, fontFamily = if (its.spot is Spot.Page) null else LocalCodeFont.current,
                    maxLines = 1, overflow = if (its.spot is Spot.Command) TextOverflow.Ellipsis else TextOverflow.StartEllipsis,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
            Primary("Open", online || its.spot is Spot.Page) { open(its) }
            IconButton({ app.core.pointAway(its.nth) }, Modifier.size(38.dp)) {
                Icon(painterResource(R.drawable.x), "Put away", Modifier.size(18.dp), tint = colours.onSurfaceVariant)
            }
        }
    }
}
