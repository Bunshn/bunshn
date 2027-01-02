package dev.bunshn.mobile

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.Strip

/** Above the message box while a thread below the open one asks something. A tap opens the thread of a question,
 * and a permission here; how many there are opens all of them. */
@Composable
fun AskStrip(app: App, strip: Strip) {
    val colours = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.bodySmall
    Surface(
        { if (strip.question) app.open(strip.threadId) else app.core.showAsk(null) },
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp).semantics {
            role = Role.Button
            onClick(if (strip.question) "Open the thread" else "Answer", null)
        },
        shape = RoundedCornerShape(14.dp), color = colours.surfaceContainer, border = BorderStroke(1.dp, colours.tertiary),
    ) {
        Row(
            Modifier.padding(start = 13.dp, end = 10.dp, top = 9.dp, bottom = 9.dp),
            Arrangement.spacedBy(8.dp), Alignment.CenterVertically,
        ) {
            Dot()
            Icon(painterResource(strip.`is`.icon()), null, Modifier.size(17.dp))
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    // The last name has its room first: the others are shortened.
                    for (name in strip.path.dropLast(1)) {
                        Text(
                            name, Modifier.weight(1f, fill = false), colours.onSurfaceVariant,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(" › ", color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
                    }
                    Text(
                        strip.path.lastOrNull() ?: "", fontWeight = FontWeight.SemiBold,
                        maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyMedium,
                    )
                }
                Text(strip.what, color = colours.onSurfaceVariant, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (strip.count > 1u) Text(
                "1 of ${strip.count}", Modifier.clickable(onClickLabel = "Show all", role = Role.Button) { app.core.showAsk(null) }.padding(8.dp),
                color = colours.tertiary, style = small, fontWeight = FontWeight.Medium,
            )
            Icon(painterResource(if (strip.question) R.drawable.chevron_right else R.drawable.chevron_up), null, Modifier.size(18.dp), tint = colours.onSurfaceVariant)
        }
    }
}

/** What a thread below the open one asks: all of it, to be answered here. */
@Composable
fun AskSheet(app: App, version: Int) {
    // Its buttons come on by themselves, a moment after it came up.
    var moment by remember { mutableIntStateOf(0) }
    val sheet = remember(version, moment) { app.core.sheet() } ?: return
    LaunchedEffect(sheet) {
        if (sheet.quiet > 0u) {
            delay(sheet.quiet.toLong())
            moment += 1
        }
    }
    val ask = remember(sheet.id, sheet.loaded, sheet.filled) { app.core.sheetAsk() }
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val name = sheet.path.lastOrNull() ?: ""
    Sheet({ app.core.closeAsk() }) { close ->
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                if (sheet.over.isEmpty()) "$name needs you" else name, Modifier.weight(1f),
                fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold,
            )
            IconButton({ app.open(sheet.threadId) }) {
                Icon(painterResource(R.drawable.maximize_2), "Open the thread", Modifier.size(18.dp), tint = muted)
            }
        }
        Text(buildAnnotatedString {
            withStyle(SpanStyle(muted)) { for (above in sheet.path.dropLast(1)) append("$above › ") }
            withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { append(name) }
        }, style = small)
        HorizontalDivider(Modifier.padding(vertical = 12.dp), color = colours.outlineVariant)
        Scrolls { scrolls -> Column(scrolls.weight(1f, fill = false).verticalScroll(rememberScrollState()), Arrangement.spacedBy(10.dp)) {
            if (sheet.failed.isNotEmpty()) ErrorNote(sheet.failed)
            if (sheet.why.isNotEmpty() && sheet.over.isEmpty()) ErrorNote(sheet.why)
            if (ask == null) {
                if (sheet.over.isEmpty()) Row(
                    Modifier.heightIn(min = 48.dp), Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
                ) {
                    Spinner()
                    Text("Loading the request", color = muted)
                }
            } else key(ask.id) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(ask.title, Modifier.weight(1f), fontSize = 15.5.sp, fontWeight = FontWeight.Medium)
                    val waits by produceState("", ask.id) {
                        while (true) {
                            value = app.core.waitsFor(ask.id)
                            delay(1000)
                        }
                    }
                    if (sheet.over.isEmpty() && waits.isNotEmpty()) Text("Waits for $waits", color = muted, style = small)
                }
                Answers(app, ask, sheet.live, sheet.over.isNotEmpty(), sheet = true)
            }
            if (sheet.over.isNotEmpty()) Row(
                Modifier.fillMaxWidth(), Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
            ) {
                Text(sheet.over, Modifier.weight(1f), muted)
                if (sheet.count > 0u) Primary("Next", true) { app.core.nextAsk(false) } else Primary("Close", true, close)
            }
        } }
        if (sheet.at > 0u && sheet.count > 1u) {
            HorizontalDivider(Modifier.padding(top = 14.dp), color = colours.outlineVariant)
            Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween, Alignment.CenterVertically) {
                IconButton({ app.core.nextAsk(true) }, enabled = sheet.at > 1u) {
                    Icon(painterResource(R.drawable.chevron_left), "The one before")
                }
                val next = sheet.next.lastOrNull()?.let { " · next: $it" } ?: ""
                Box(Modifier.weight(1f), Alignment.Center) {
                    Text("${sheet.at} of ${sheet.count}$next", color = muted, style = small, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                IconButton({ app.core.nextAsk(false) }, enabled = sheet.at < sheet.count) {
                    Icon(painterResource(R.drawable.chevron_right), "The next one")
                }
            }
        }
    }
}
