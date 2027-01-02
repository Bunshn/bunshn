package dev.bunshn.mobile

import android.Manifest
import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.bunshn_mobile_core.Hit
import uniffi.bunshn_mobile_core.Mark
import uniffi.bunshn_mobile_core.Polish

/** Every message on every paired computer, by its words. */
@Composable
fun SearchScreen(app: App, version: Int, onClose: () -> Unit) {
    val core = app.core
    val dictation = app.dictation
    val me = remember { Any() }
    var query by rememberSaveable { mutableStateOf("") }
    // What the results are of, once all computers have answered.
    var done by rememberSaveable { mutableStateOf("") }
    val results = remember(version) { core.results() }
    LaunchedEffect(query) {
        // Back from a chat.
        if (query == done && core.results().hits.isNotEmpty()) return@LaunchedEffect
        if (query.isNotEmpty()) delay(PAUSE)
        core.search(query)
        done = query
    }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    LaunchedEffect(Unit) { if (query.isEmpty()) focus.requestFocus() }
    LocalView.current.keepScreenOn = dictation.listening
    val mic = rememberLauncherForActivityResult(RequestPermission()) { ok ->
        // The words as they are: no agent is asked to tidy them.
        if (ok) dictation.start("For the search", me, { pcm, _, _ ->
            val said = core.writeDown(pcm, Polish.VERBATIM, "").trimEnd('.', '?', '!', ',')
            if (said.isNotBlank()) query = said
        }) {}
    }
    DisposableEffect(Unit) { onDispose { dictation.leave(me) } }
    Back { onClose() }
    val open = { hit: Hit, message: Long? ->
        keyboard?.hide()
        app.openHit(hit.computer, hit.threadId, message)
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.surfaceDim, contentColor = MaterialTheme.colorScheme.onSurface,
        bottomBar = {
            Column(
                Modifier.windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars))
                    .padding(start = 12.dp, end = 12.dp, bottom = 14.dp),
                Arrangement.spacedBy(12.dp),
            ) {
                if (query.isNotBlank()) {
                    if (results.note.isNotEmpty()) Note(R.drawable.circle_alert, results.note)
                    if (results.away.isNotEmpty()) Note(R.drawable.cloud_off, results.away.joinToString("\n"))
                }
                ErrorNote(dictation.error)
                WritingDown(dictation, null)
                if (dictation.listening) Recording(dictation) { dictation.done() }
                else SearchField(query, { query = it }, "Search", results.waiting, Modifier.focusRequester(focus)) {
                    if (query.isNotEmpty()) IconButton({
                        query = ""
                        focus.requestFocus()
                    }) {
                        Icon(painterResource(R.drawable.x), "Clear", Modifier.size(20.dp), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    FilledIconButton({
                        keyboard?.hide()
                        mic.launch(Manifest.permission.RECORD_AUDIO)
                    }, Modifier.size(44.dp), !dictation.writing) { Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(20.dp)) }
                }
            }
        },
    ) { inner ->
        if (query.isBlank()) return@Scaffold
        LazyColumn(Modifier.padding(inner).fillMaxSize()) {
            items(results.hits, { "${it.computer}/${it.threadId}" }) { HitRow(it) { message -> open(it, message) } }
        }
        if (results.hits.isEmpty() && !results.waiting && done == query) {
            Box(Modifier.padding(inner).fillMaxSize(), Alignment.Center) {
                Text("Nothing found", color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

/** Milliseconds without a key before what is typed is looked for. */
private const val PAUSE = 300L

/** A thread with what was found in it. Each line goes to its message, the rest to the newest. */
@Composable
private fun HitRow(hit: Hit, onOpen: (Long?) -> Unit) {
    val colours = MaterialTheme.colorScheme
    val small = MaterialTheme.typography.bodyMedium
    val date = hit.age.ifEmpty {
        DateUtils.formatDateTime(LocalContext.current, hit.at, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH)
    }
    Column(Modifier.fillMaxWidth().clickable { onOpen(hit.lines.firstNotNullOfOrNull { it.message }) }.padding(start = 20.dp, top = 14.dp)) {
        Row(Modifier.padding(end = 20.dp), Arrangement.spacedBy(12.dp)) {
            Text(
                marked(hit.title, hit.marks), Modifier.weight(1f).alignByBaseline(),
                if (hit.archived) colours.onSurfaceVariant else colours.onSurface,
                fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
            Text(date, Modifier.alignByBaseline(), colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall, maxLines = 1)
        }
        Text(
            hit.place, Modifier.padding(end = 20.dp, bottom = 4.dp), colours.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        for (line in hit.lines) {
            val go = line.message?.let { id -> Modifier.clickable { onOpen(id) } } ?: Modifier
            Text(
                marked(line.text, line.marks), go.fillMaxWidth().padding(end = 20.dp).padding(vertical = 3.dp), colours.onSurfaceVariant,
                style = small, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
        HorizontalDivider(Modifier.padding(top = 12.dp), color = colours.outlineVariant)
    }
}

@Composable
private fun marked(text: String, marks: List<Mark>) = buildAnnotatedString {
    val colours = MaterialTheme.colorScheme
    append(text)
    val style = SpanStyle(colours.onSurface, fontWeight = FontWeight.SemiBold, background = colours.primary.copy(alpha = .16f))
    for (mark in marks) addStyle(style, mark.from.toInt(), mark.to.toInt())
}

@Composable
fun SearchField(
    text: String, onText: (String) -> Unit, hint: String, waiting: Boolean, modifier: Modifier, end: @Composable RowScope.() -> Unit,
) = Surface(
    Modifier.fillMaxWidth(), RoundedCornerShape(18.dp), MaterialTheme.colorScheme.surfaceContainer,
    border = BorderStroke(1.dp, MaterialTheme.colorScheme.outline),
) {
    Row(Modifier.heightIn(min = 56.dp).padding(start = 14.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(18.dp), Alignment.Center) {
            if (waiting) Spinner()
            else Icon(painterResource(R.drawable.search), null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        Typing(text, { onText(it.replace('\n', ' ')) }, hint, modifier.weight(1f).padding(horizontal = 12.dp), Modifier, at = Alignment.CenterStart, maxLines = 1)
        end()
    }
}

/** In the place of the message box: goes from one message of the open chat that has the text to the
 * next. */
@Composable
fun FindBar(app: App, version: Int, online: Boolean, error: String, onClose: () -> Unit) {
    val core = app.core
    var text by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(text) {
        if (text.isNotEmpty()) delay(PAUSE)
        core.find(text)
    }
    val close = {
        core.find("")
        onClose()
    }
    BackHandler { close() }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    val found = remember(version) { core.found() }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Column(
        Modifier.windowInsetsPadding(WindowInsets.ime.union(WindowInsets.navigationBars)).padding(horizontal = 14.dp, vertical = 8.dp),
        Arrangement.spacedBy(8.dp),
    ) {
        ErrorNote(error)
        SearchField(text, { text = it }, "Find in this chat", found.waiting && online, Modifier.focusRequester(focus)) {
            if (text.isNotBlank() && !found.waiting) Text("${found.at}/${found.of}", color = muted, fontSize = 13.sp, maxLines = 1)
            for ((icon, what, up) in listOf(
                Triple(R.drawable.chevron_up, "Earlier", true), Triple(R.drawable.chevron_down, "Later", false),
            )) {
                val more = if (up) found.at < found.of else found.at > 1u
                IconButton({ core.findNext(up) }, Modifier.size(40.dp), more) { Icon(painterResource(icon), what, Modifier.size(20.dp)) }
            }
            IconButton(close, Modifier.size(40.dp)) { Icon(painterResource(R.drawable.x), "Close", Modifier.size(20.dp), tint = muted) }
        }
    }
}
