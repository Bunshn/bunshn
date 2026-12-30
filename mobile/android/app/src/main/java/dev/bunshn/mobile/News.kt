package dev.bunshn.mobile

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlin.concurrent.thread
import uniffi.bunshn_mobile_core.NoteEntry
import uniffi.bunshn_mobile_core.NotesTell
import uniffi.bunshn_mobile_core.notesDue
import uniffi.bunshn_mobile_core.notesMore
import uniffi.bunshn_mobile_core.notesPage
import uniffi.bunshn_mobile_core.notesRefused
import uniffi.bunshn_mobile_core.notesStart
import uniffi.bunshn_mobile_core.notesStore
import uniffi.bunshn_mobile_core.notesTell

/** Older versions that one press adds. */
private const val MORE = 10

/** "What's new": the notice after an update and the page. The Rust core has the rules. */
class News(private val app: App) {
    private val store = app.getSharedPreferences("news", Context.MODE_PRIVATE)
    private val dir = app.noBackupFilesDir.path

    /** The page is up. */
    var open by mutableStateOf(false)

    /** The version to say "Updated to" for, until the user has seen or closed it. */
    private var updated by mutableStateOf(store.getString("updated", null))

    /** At the start of the app, which may be in the background: the notice waits until it is seen. */
    fun start() {
        val info = app.packageManager.getPackageInfo(app.packageName, 0)
        val installed = app.update.installed
        notesStart(dir, installed, info.firstInstallTime != info.lastUpdateTime)
        when (notesTell(dir, installed)) {
            NotesTell.YES -> put(installed)
            // It depends on the release notes.
            NotesTell.ASK -> thread {
                fetch(null)
                if (notesTell(dir, installed) == NotesTell.YES) put(installed)
            }
            NotesTell.NO -> {}
        }
    }

    private fun put(version: String?) {
        updated = version
        store.edit().putString("updated", version).apply()
    }

    @Composable
    fun Notice() {
        val version = updated?.takeIf { it == app.update.installed } ?: return
        Note(R.drawable.smartphone, "Updated to $version") {
            TextButton({
                put(null)
                open = true
            }) { Text("What's new") }
            IconButton({ put(null) }, Modifier.size(32.dp)) {
                Icon(painterResource(R.drawable.x), "Dismiss", Modifier.size(16.dp))
            }
        }
    }

    /** Ask GitHub if it is time, and keep the answer. One at a time: it goes on after the page is left. */
    @Synchronized
    private fun fetch(offered: String?) {
        val installed = app.update.installed
        if (!notesDue(dir, installed, offered, System.currentTimeMillis().toULong())) return
        try {
            val pages = app.update.releases { notesMore(dir, installed, it) }
            val now = System.currentTimeMillis().toULong()
            if (pages == null) notesRefused(dir, installed, offered, now) else notesStore(dir, installed, offered, pages, now)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // The page says what it lacks.
        }
    }

    @OptIn(ExperimentalMaterial3Api::class)
    @Composable
    fun Screen() {
        BackHandler { open = false }
        val offered = app.update.offered
        var more by remember { mutableIntStateOf(0) }
        var fetching by remember { mutableStateOf(true) }
        var all by rememberSaveable { mutableStateOf(false) }
        LaunchedEffect(offered) {
            fetching = true
            withContext(Dispatchers.IO) { fetch(offered) }
            fetching = false
        }
        val page = remember(offered, more, fetching) { notesPage(dir, app.update.installed, offered, more.toUInt()) }
        Scaffold(topBar = {
            TopAppBar(
                { Text("What's new") },
                navigationIcon = {
                    IconButton({ open = false }) { Icon(painterResource(R.drawable.arrow_left), "Back") }
                },
            )
        }) { inner ->
            LazyColumn(Modifier.padding(inner).fillMaxSize().padding(horizontal = 18.dp)) {
                item {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Text("New for you", style = MaterialTheme.typography.titleMedium)
                        for (line in page.fresh) Bullet(line)
                    }
                }
                // What an offered update brings is not folded away.
                page.message?.takeIf { all || offered != null }?.let {
                    item { Faint(if (fetching) "Getting the notes from GitHub\u2026" else it) }
                }
                items(page.entries.filter { it.coming }) { Version(it) }
                item {
                    TextButton({ all = !all }, Modifier.padding(top = 10.dp)) {
                        Icon(
                            painterResource(if (all) R.drawable.chevron_down else R.drawable.chevron_right),
                            null, Modifier.size(15.dp),
                        )
                        Text("All changes")
                    }
                }
                if (all) {
                    items(page.entries.filter { !it.coming }) { Version(it) }
                    if (page.older > 0u) item {
                        TextButton({ more += MORE }) { Text("Show older versions") }
                    }
                }
            }
        }
    }

    @Composable
    private fun Bullet(line: String) = Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("\u2022")
        Text(line, style = MaterialTheme.typography.bodyMedium)
    }

    @Composable
    private fun Faint(text: String) =
        Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)

    @Composable
    private fun Version(entry: NoteEntry) {
        val context = LocalContext.current
        Column(Modifier.padding(top = 14.dp), Arrangement.spacedBy(8.dp)) {
            Column {
                Text(entry.version, style = MaterialTheme.typography.titleMedium)
                Faint(if (entry.coming) "${entry.date} \u00b7 Not installed yet" else entry.date)
            }
            for (group in entry.groups) Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(group.heading, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.Medium)
                for (line in group.lines) Bullet(line)
            }
            entry.nothing?.let { Faint(it) }
            TextButton({
                runCatching {
                    context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(entry.url)))
                }
            }) { Text("Full release on GitHub") }
        }
    }
}
