package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.DayLine

/** What the agents did since midnight, on all computers. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TodayScreen(app: App, version: Int, onClose: () -> Unit) {
    val core = app.core
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val life = LocalLifecycleOwner.current
    // A wait that goes on grows without news from the computer. Not in a pocket.
    val minute by produceState(0, life) {
        life.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                value += 1
                delay(60_000)
            }
        }
    }
    val today = remember(version, minute) { core.today() }
    val several = remember(version) { core.computers().size > 1 }
    var asked by remember { mutableStateOf(false) }
    LaunchedEffect(today.now) {
        // Turns that begin and end one after the other ask once.
        if (asked) delay(1_000)
        life.repeatOnLifecycle(Lifecycle.State.STARTED) {
            asked = true
            core.askToday()
        }
    }
    BackHandler { onClose() }
    Scaffold(
        topBar = {
            TopAppBar(
                navigationIcon = { IconButton(onClose) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
                title = {
                    Column {
                        Text("Today", fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold)
                        if (several) Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(painterResource(R.drawable.laptop), null, Modifier.padding(end = 5.dp).size(13.dp), tint = muted)
                            Text("All computers", color = muted, fontSize = 13.sp, lineHeight = 17.sp)
                        }
                    }
                },
            )
        },
        bottomBar = {
            if (today.away.isNotEmpty()) Box(Modifier.navigationBarsPadding().padding(start = 12.dp, end = 12.dp, bottom = 14.dp)) {
                Note(R.drawable.cloud_off, today.away.joinToString("\n"))
            }
        },
    ) { inner ->
        if (!today.known) {
            if (today.waiting) Box(Modifier.padding(inner).fillMaxSize(), Alignment.Center) { Spinner(24.dp) }
            return@Scaffold
        }
        val open = { line: DayLine -> app.openThread(line.computer, line.threadId, null) }
        Column(Modifier.padding(inner).fillMaxSize().verticalScroll(rememberScrollState()).padding(top = 4.dp, bottom = 20.dp)) {
            Column(Modifier.padding(horizontal = 14.dp), Arrangement.spacedBy(8.dp)) {
                Row(Modifier.height(IntrinsicSize.Min), Arrangement.spacedBy(8.dp)) {
                    Card("${today.work}", "work now", Modifier.weight(1f))
                    Card("${today.needYou}", "need you", Modifier.weight(1f), today.needYou > 0u)
                }
                Row(Modifier.height(IntrinsicSize.Min), Arrangement.spacedBy(8.dp)) {
                    Card(today.spent, "spent", Modifier.weight(1f))
                    Card(today.waited, "agents waited for you", Modifier.weight(1f))
                }
            }
            if (today.costs.isNotEmpty()) Head("Spent, by thread")
            for (line in today.costs) Cost(line) { open(line) }
            if (today.waits.isNotEmpty()) Head("Waited for you")
            for (line in today.waits) Wait(line) { open(line) }
            if (today.costs.isNotEmpty()) Text(
                "Cost as the agents report it. Since midnight.", Modifier.padding(start = 14.dp, end = 14.dp, top = 16.dp),
                muted, style = MaterialTheme.typography.bodySmall,
            )
        }
    }
}

@Composable
private fun Card(number: String, what: String, modifier: Modifier, dot: Boolean = false) = Surface(
    modifier.fillMaxHeight().semantics(mergeDescendants = true) {}, RoundedCornerShape(16.dp),
    MaterialTheme.colorScheme.surfaceContainer, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
) {
    Row(Modifier.padding(14.dp), verticalAlignment = Alignment.Top) {
        Column(Modifier.weight(1f)) {
            Text(number, fontSize = 26.sp, lineHeight = 32.sp, fontWeight = FontWeight.SemiBold)
            Text(what, Modifier.padding(top = 2.dp), MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
        }
        if (dot) Box(Modifier.padding(top = 11.dp)) { Dot() }
    }
}

@Composable
private fun Head(text: String) = Text(
    text, Modifier.padding(start = 14.dp, end = 14.dp, top = 26.dp, bottom = 6.dp),
    fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodyMedium,
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Cost(line: DayLine, onOpen: () -> Unit) = Column(
    Modifier.fillMaxWidth().clickable(line.threadId.isNotEmpty(), onClick = onOpen).heightIn(min = 48.dp)
        .padding(horizontal = 14.dp, vertical = 9.dp),
    Arrangement.spacedBy(7.dp),
) {
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        FlowRow(Modifier.weight(1f), Arrangement.spacedBy(10.dp)) {
            Title(line.title)
            if (line.about.isNotEmpty()) Text(
                line.about, Modifier.align(Alignment.CenterVertically), MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
        val type = MaterialTheme.typography
        Text(line.amount, style = type.bodyMedium.copy(lineHeight = type.bodyLarge.lineHeight))
    }
    // Of the largest: the numbers say it exactly.
    Box(
        Modifier.fillMaxWidth(line.part).widthIn(min = 8.dp).height(8.dp)
            .background(MaterialTheme.colorScheme.primary, CircleShape),
    )
}

@Composable
private fun Wait(line: DayLine, onOpen: () -> Unit) = Column(
    Modifier.fillMaxWidth().clickable(line.threadId.isNotEmpty(), onClick = onOpen).padding(horizontal = 14.dp),
) {
    Row(
        Modifier.heightIn(min = 48.dp).padding(vertical = 8.dp), Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Title(line.title)
            if (line.about.isNotEmpty()) Text(
                line.about, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
                maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        if (line.needsYou) Dot()
        Text(line.amount, style = MaterialTheme.typography.bodyMedium)
    }
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
}

@Composable
private fun Title(text: String) = Text(
    text, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
)
