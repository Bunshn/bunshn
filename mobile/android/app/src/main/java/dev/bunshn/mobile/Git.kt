package dev.bunshn.mobile

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.ChecksAre
import uniffi.bunshn_mobile_core.CoreException
import uniffi.bunshn_mobile_core.FileChange
import uniffi.bunshn_mobile_core.Next
import uniffi.bunshn_mobile_core.Pr
import uniffi.bunshn_mobile_core.PrIs
import uniffi.bunshn_mobile_core.Repo
import uniffi.bunshn_mobile_core.Scope
import uniffi.bunshn_mobile_core.Status

/** The changes that the chips choose from. */
enum class Seen(val title: String, val scope: Scope) {
    UNCOMMITTED("Uncommitted", Scope.Uncommitted), THREAD("This thread", Scope.Thread), BRANCH("Whole branch", Scope.Branch)
}

@Composable
fun SeenChips(seen: Seen, onPick: (Seen) -> Unit) = Row(
    Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 14.dp, vertical = 6.dp),
    Arrangement.spacedBy(8.dp),
) {
    for (its in Seen.entries) PickChip(its == seen, { onPick(its) }) { Text(its.title, fontSize = 14.5.sp, maxLines = 1) }
}

/** One of a row to pick from. */
@Composable
fun PickChip(on: Boolean, onPick: () -> Unit, content: @Composable RowScope.() -> Unit) {
    val colours = MaterialTheme.colorScheme
    Surface(
        Modifier.clip(CircleShape).selectable(on, role = Role.RadioButton, onClick = onPick), CircleShape,
        if (on) colours.surfaceContainerHigh else colours.background, border = BorderStroke(1.dp, colours.outlineVariant),
    ) {
        Row(Modifier.padding(horizontal = 12.dp, vertical = 7.dp), verticalAlignment = Alignment.CenterVertically, content = content)
    }
}

/** One thing at a time that git does on the computer, and what went wrong with it. */
class Work(private val scope: CoroutineScope) {
    /** "Pushing…", "" when it does nothing. */
    var doing by mutableStateOf("")
        private set
    var error by mutableStateOf("")

    /** The error is that the remote has more commits. */
    var behind by mutableStateOf(false)
        private set

    /** What did work before an error. */
    private var done = ""

    fun start(what: String, act: suspend () -> Unit) {
        if (doing.isNotEmpty()) return
        doing = what
        clear()
        scope.launch {
            try {
                act()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = done + why(e)
                behind = e is CoreException.Behind
            } finally {
                doing = ""
            }
        }
    }

    /** The first part is `done`, and the same goes on with this. */
    fun next(what: String, done: String) {
        doing = what
        this.done = done
    }

    fun clear() {
        done = ""
        error = ""
        behind = false
    }
}

/** What a hook or a remote said, which can be long. */
@Composable
private fun Trouble(why: String) {
    if (why.isNotEmpty()) Box(Modifier.heightIn(max = 180.dp).verticalScroll(rememberScrollState())) { ErrorNote(why) }
}

@Composable
fun PrCard(pr: Pr, idle: Boolean, onFix: () -> Unit) = Surface(
    Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 8.dp), RoundedCornerShape(14.dp),
    MaterialTheme.colorScheme.surfaceContainer, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
) {
    val colours = MaterialTheme.colorScheme
    val context = LocalContext.current
    val (word, tone) = when (pr.state) {
        PrIs.OPEN -> "Open" to colours.secondary
        PrIs.MERGED -> "Merged" to colours.tertiary
        PrIs.CLOSED -> "Closed" to colours.error
    }
    Column(Modifier.padding(12.dp), Arrangement.spacedBy(10.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(R.drawable.git_pull_request), null, Modifier.size(17.dp), tint = tone)
            Text(pr.title, Modifier.weight(1f), fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            Text(word, color = tone, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
        }
        pr.checks?.let {
            val (icon, tint) = when (it.are) {
                ChecksAre.FAILED -> R.drawable.circle_x to colours.error
                ChecksAre.RUNNING -> null to colours.onSurfaceVariant
                ChecksAre.PASSED -> R.drawable.circle_check to colours.secondary
            }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                // Beside the first line, whatever the size of the text.
                val line = with(LocalDensity.current) { MaterialTheme.typography.bodyMedium.lineHeight.toDp() }
                Box(Modifier.size(17.dp, line), Alignment.Center) {
                    if (icon == null) Spinner() else Icon(painterResource(icon), null, Modifier.size(17.dp), tint = tint)
                }
                Text(it.line, style = MaterialTheme.typography.bodyMedium)
            }
        }
        if (pr.missing.isNotEmpty()) Text(pr.missing, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
        if (pr.way.isNotEmpty()) Row(
            horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.git_branch), null, Modifier.size(17.dp).padding(1.dp), tint = colours.onSurfaceVariant)
            Text(
                pr.way, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
            )
        }
        val fails = pr.checks?.are == ChecksAre.FAILED
        if (fails || pr.url.isNotEmpty()) FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (fails) Primary("Have it fixed", idle, onFix)
            if (pr.url.isNotEmpty()) Secondary("Open on ${pr.host}", true, R.drawable.external_link) { open(context, pr.url) }
        }
    }
}

/** Under the changes: what comes next. A commit may leave files out, so what comes after it is there
 * as well. */
@Composable
fun GitBar(
    app: App, repo: Repo, online: Boolean, work: Work, onCommit: () -> Unit, onPush: () -> Unit, onPr: () -> Unit,
    onAsk: () -> Unit,
) {
    val idle = online && work.doing.isEmpty()
    val step = repo.dirty > 0u || repo.next != Next.NOTHING
    if (!step && work.doing.isEmpty() && work.error.isEmpty()) return
    val colours = MaterialTheme.colorScheme
    HorizontalDivider(color = colours.outlineVariant)
    Column(
        Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp), Arrangement.spacedBy(10.dp),
    ) {
        Trouble(work.error)
        if (work.behind) Secondary("Ask the agent to sort it out", true, onClick = onAsk)
        if (!online) Text(
            "Git runs on ${app.computerName()}, which is away", color = colours.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall,
        )
        // What does not fit beside the text goes under it.
        FlowRow(
            Modifier.fillMaxWidth(), Arrangement.SpaceBetween, Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
        ) {
            if (work.doing.isNotEmpty()) Row(
                Modifier.heightIn(min = BUTTON), Arrangement.spacedBy(10.dp), Alignment.CenterVertically,
            ) {
                Spinner()
                Text(work.doing)
            } else if (step) Column(Modifier.padding(end = 10.dp)) {
                Text(repo.line, fontWeight = FontWeight.Medium)
                if (repo.under.isNotEmpty()) Text(
                    repo.under, color = colours.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
                )
            }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                val commits = repo.dirty > 0u
                if (commits) Primary("Commit…", idle, onCommit)
                val then = @Composable { text: String, go: () -> Unit ->
                    if (commits) Secondary(text, idle, onClick = go) else Primary(text, idle, go)
                }
                when (repo.next) {
                    Next.PUSH -> then("Push", onPush)
                    Next.PULL_REQUEST -> then("Open pull request", onPr)
                    Next.NOTHING -> {}
                }
            }
        }
    }
}

/** A message, the files that go in, and the commit. `text` outlives the sheet until it is used. */
@Composable
fun CommitSheet(
    app: App, chat: Chat, repo: Repo, online: Boolean, text: MutableState<String>, work: Work,
    onCommit: (List<String>, Boolean) -> Unit, onClose: () -> Unit,
) = Sheet(onClose) {
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val dictation = app.dictation
    val scope = rememberCoroutineScope()
    val keyboard = LocalSoftwareKeyboardController.current
    var files by remember { mutableStateOf<List<FileChange>?>(null) }
    var unread by remember { mutableStateOf("") }
    var out by rememberSaveable { mutableStateOf(listOf<String>()) }
    LaunchedEffect(online, repo.version, chat.changes) {
        if (!online) return@LaunchedEffect
        try {
            val got = withContext(Dispatchers.Default) { app.core.changes(Scope.Uncommitted) }
            // All are in at first. What the agent changes while this is open is not.
            files?.let { had -> out = out + (got.map { it.path } - had.map { it.path }.toSet()) }
            files = got
            unread = ""
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            unread = why(e)
        }
    }

    var writing by remember { mutableStateOf(false) }
    var unwritten by remember { mutableStateOf("") }
    val write = {
        val before = text.value
        writing = true
        unwritten = ""
        scope.launch {
            try {
                val got = app.core.commitMessage(chat.threadId)
                // Not over what was typed meanwhile.
                if (text.value == before) text.value = got
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                unwritten = "No message was written: ${why(e)}"
            } finally {
                writing = false
            }
        }
    }
    LaunchedEffect(Unit) { if (online && text.value.isBlank()) write() }

    LocalView.current.keepScreenOn = dictation.listening
    val mic = rememberLauncherForActivityResult(RequestPermission()) { ok ->
        if (ok) dictation.start { said -> text.value = listOf(text.value.trimEnd(), said).filter { it.isNotEmpty() }.joinToString(" ") }
    }
    DisposableEffect(Unit) { onDispose { dictation.leave() } }

    Row(
        Modifier.fillMaxWidth().padding(bottom = 12.dp), Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        Text("Commit", fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        if (repo.branch.isNotEmpty()) Row(
            Modifier.weight(1f), Arrangement.spacedBy(6.dp, Alignment.End), Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.git_branch), null, Modifier.size(14.dp), tint = muted)
            Text(
                repo.branch, Modifier.weight(1f, fill = false), color = muted, style = MaterialTheme.typography.bodyMedium,
                maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
            )
        }
    }
    val shown = files
    val picked = shown.orEmpty().filter { it.path !in out }
    val twice = remember(shown) { shown.orEmpty().groupBy { it.name }.filterValues { it.size > 1 }.keys }
    LazyColumn(Modifier.weight(1f, fill = false)) {
        item {
            Column(
                Modifier.fillMaxWidth().padding(bottom = 6.dp).border(1.dp, colours.outline, RoundedCornerShape(8.dp))
                    .padding(start = 11.dp, top = 11.dp, end = 5.dp, bottom = 5.dp),
            ) {
                Typing(
                    text.value, { text.value = it }, if (writing) "Writing a message…" else "What changed?",
                    Modifier.fillMaxWidth(), Modifier.heightIn(min = 72.dp).padding(end = 6.dp), 14.5.sp, maxLines = 8,
                )
                Row(Modifier.align(Alignment.End), verticalAlignment = Alignment.CenterVertically) {
                    if (writing) Box(Modifier.size(40.dp), Alignment.Center) { Spinner() }
                    else IconButton({ write() }, Modifier.size(40.dp), online) {
                        Icon(painterResource(R.drawable.sparkles), "Write another message", Modifier.size(18.dp), tint = muted)
                    }
                    IconButton({
                        keyboard?.hide()
                        mic.launch(Manifest.permission.RECORD_AUDIO)
                    }, Modifier.size(40.dp), !dictation.listening) {
                        Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(18.dp), tint = muted)
                    }
                }
            }
        }
        if (unwritten.isNotEmpty()) item { Text(unwritten, Modifier.padding(bottom = 6.dp), color = muted, style = small) }
        if (unread.isNotEmpty()) item { ErrorNote(unread) }
        else if (shown == null) item { Box(Modifier.fillMaxWidth().padding(12.dp), Alignment.Center) { Spinner() } }
        else if (shown.isEmpty()) item { Text("Nothing left to commit", Modifier.padding(vertical = 10.dp), color = muted) }
        items(shown.orEmpty(), { it.path }) { file ->
            val on = file.path !in out
            Row(
                Modifier.fillMaxWidth().toggleable(on, role = Role.Checkbox) { out = if (it) out - file.path else out + file.path }
                    .heightIn(min = 42.dp),
                Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
            ) {
                Checkbox(on, null)
                Column(Modifier.weight(1f)) {
                    Text(
                        file.name, color = if (on) colours.onSurface else muted, style = MaterialTheme.typography.bodyMedium,
                        maxLines = 1, overflow = TextOverflow.MiddleEllipsis,
                    )
                    if (file.name in twice && file.about.isNotEmpty()) Text(
                        file.about, color = muted, style = small, maxLines = 1, overflow = TextOverflow.StartEllipsis,
                    )
                }
                Counts(file.additions, file.deletions)
            }
        }
    }
    Column(Modifier.padding(top = 10.dp), Arrangement.spacedBy(10.dp)) {
        if (dictation.listening) {
            Recording(dictation) { dictation.finish(send = false) }
            return@Column
        }
        WritingDown(dictation, chat.hold)
        ErrorNote(dictation.error)
        Trouble(work.error)
        if (chat.status != Status.IDLE) Note(
            R.drawable.circle_alert, "The agent is still working in this folder", colours.tertiary,
        )
        val busy = work.doing.isNotEmpty()
        if (busy) Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
            Spinner()
            Text(work.doing)
        }
        val ready = online && !busy && text.value.isNotBlank() && picked.isNotEmpty() && !dictation.writing
        val paths = { picked.flatMap { it.paths } }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Primary(if (picked.size == 1) "Commit 1 file" else "Commit ${picked.size} files", ready) { onCommit(paths(), false) }
            if (repo.remote) Secondary("Commit and push", ready) { onCommit(paths(), true) }
        }
        val where = app.computerName()
        Text(
            if (online) "On $where. Your git hooks run there." else "$where is away. You can commit when it is back.",
            color = muted, style = small,
        )
    }
}

/** What a new pull request says, and where it goes. */
@Composable
fun PrSheet(app: App, chat: Chat, online: Boolean, work: Work, onClose: () -> Unit) = Sheet(onClose) { close ->
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val small = MaterialTheme.typography.bodySmall
    val context = LocalContext.current
    val new = remember { app.core.prDraft() } ?: return@Sheet
    var title by rememberSaveable { mutableStateOf(new.title) }
    var body by rememberSaveable { mutableStateOf(new.body) }
    var base by rememberSaveable { mutableStateOf(new.base) }
    var draft by rememberSaveable { mutableStateOf(false) }
    // Where it can be made without the computer's sign-in.
    var page by rememberSaveable { mutableStateOf("") }
    Text("Open pull request", fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
    Text("${new.repository} on ${new.host}", Modifier.padding(bottom = 10.dp), color = muted, style = MaterialTheme.typography.bodyMedium)
    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState()), Arrangement.spacedBy(6.dp)) {
        val name = @Composable { text: String -> Text(text, Modifier.padding(top = 4.dp), color = muted, style = small) }
        name("Title")
        Field(title, { title = it }, "Title", Modifier.fillMaxWidth())
        name("Description")
        // A long one is read from its start.
        Field(
            body, { body = it }, "What it changes, and why", Modifier.fillMaxWidth().heightIn(max = 220.dp),
            caret = { 0 },
        )
        name("From ${new.branch} into")
        Field(base, { base = it }, "Branch", Modifier.fillMaxWidth())
        Row(
            Modifier.fillMaxWidth().toggleable(draft, role = Role.Switch) { draft = it }.heightIn(min = 46.dp),
            Arrangement.SpaceBetween, Alignment.CenterVertically,
        ) {
            Text("Draft")
            Switch(draft, null)
        }
    }
    Column(Modifier.padding(top = 10.dp), Arrangement.spacedBy(10.dp)) {
        Trouble(work.error)
        if (page.isNotEmpty()) Note(
            R.drawable.circle_alert, "${app.computerName()} is not signed in to ${new.host}", colours.tertiary,
            "Sign in there, in Settings > Git & worktrees, or open it in the browser.",
        )
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val idle = online && work.doing.isEmpty() && title.isNotBlank() && base.isNotBlank()
            Primary(work.doing.ifEmpty { "Open pull request" }, idle) {
                page = ""
                work.start("Opening…") {
                    page = app.core.openPr(chat.threadId, title, body, base, draft)
                    if (page.isEmpty()) close()
                }
            }
            if (page.isNotEmpty()) Secondary("Open in browser", true, R.drawable.external_link) { open(context, page) }
        }
    }
}
