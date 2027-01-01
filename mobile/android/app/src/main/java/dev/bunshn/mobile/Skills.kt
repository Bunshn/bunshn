package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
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
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.SkillRow

/** The skills that the agents have for a project, to read and search. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SkillsScreen(app: App, version: Int, onBack: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    val online = remember(version) { app.core.link() } == uniffi.bunshn_mobile_core.Link.Online
    val projects = remember(version) { app.core.noteProjects() }
    var picked by rememberSaveable { mutableStateOf(projects.firstOrNull()?.id) }
    val project = projects.find { it.id == picked } ?: projects.firstOrNull()
    val of = project?.id
    var find by rememberSaveable { mutableStateOf("") }
    var came by remember { mutableIntStateOf(0) }
    var error by remember(of) { mutableStateOf("") }
    // Asks until every harness has answered, and no longer once the page is left.
    LaunchedEffect(of, online) {
        if (online && of != null) error = tried {
            do {
                val more = app.core.askSkills(of)
                came++
            } while (more)
        }
    }
    val page = remember(of, find, came) { of?.let { app.core.skillsPage(it, find) } }
    var pick by remember { mutableStateOf(false) }
    BackHandler(onBack = onBack)
    Scaffold(
        topBar = {
            TopAppBar(
                { Text("Skills", style = MaterialTheme.typography.titleMedium) },
                navigationIcon = { IconButton(onBack) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
                actions = { ComputerPicker(app, version) },
            )
        },
    ) { inner ->
        LazyColumn(
            Modifier.padding(inner).fillMaxSize(),
            contentPadding = PaddingValues(start = 18.dp, end = 18.dp, bottom = 24.dp),
        ) {
            item {
                if (project != null) Row(Modifier.padding(bottom = 12.dp)) {
                    PickChip(true, { if (projects.size > 1) pick = true }) {
                        Text(project.name, Modifier.weight(1f, false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                        if (projects.size > 1) Icon(
                            painterResource(R.drawable.chevron_down), "Another project",
                            Modifier.padding(start = 6.dp).size(14.dp),
                        )
                    }
                }
                SearchField(find, { find = it }, "Search skills", false, Modifier) {}
                if (error.isNotEmpty()) ErrorNote(error)
                if (!online) Note(R.drawable.cloud_off, "${app.computerName()} is away")
                if (project == null) Text("No projects", Modifier.padding(top = 20.dp), colours.onSurfaceVariant)
                else if (page == null && online && error.isEmpty()) Column(Modifier.padding(top = 20.dp)) { Spinner() }
            }
            if (page == null) return@LazyColumn
            for (group in page.groups) {
                item {
                    Text(
                        group.title, Modifier.padding(top = 20.dp, bottom = 4.dp), colours.primary,
                        fontWeight = FontWeight.Medium, fontSize = 15.sp,
                    )
                }
                items(group.rows) { Skill(it) }
            }
            items(page.notes) { Text(it, Modifier.padding(top = 20.dp), color = colours.onSurfaceVariant, fontSize = 13.sp) }
            if (page.asking.isNotEmpty() && online && error.isEmpty()) item {
                Row(Modifier.padding(top = 20.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
                    Spinner()
                    Text(page.asking, color = colours.onSurfaceVariant, fontSize = 13.sp)
                }
            }
        }
    }
    if (pick) Sheet({ pick = false }) { close ->
        for (p in projects) Pickable(p.name, p.id == project?.id) {
            picked = p.id
            close()
        }
    }
}

/** A name, one line about it, and a mark per harness: bright if it can use it, pale if not. */
@Composable
private fun Skill(skill: SkillRow) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().padding(vertical = 8.dp),
        Arrangement.spacedBy(12.dp), Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(skill.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (skill.line.isNotEmpty()) Text(
                skill.line, color = if (skill.waits) colours.tertiary else colours.onSurfaceVariant,
                fontSize = 13.sp, lineHeight = 17.sp, maxLines = if (skill.waits) 2 else 1, overflow = TextOverflow.Ellipsis,
            )
        }
        for (use in skill.uses) Icon(
            painterResource(mark(use.harness)), use.says, Modifier.size(16.dp),
            if (use.can) colours.onSurface else colours.onSurfaceVariant.copy(alpha = .35f),
        )
    }
}
