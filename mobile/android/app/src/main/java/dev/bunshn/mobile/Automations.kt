package dev.bunshn.mobile

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import androidx.compose.ui.unit.sp
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.launch
import uniffi.bunshn_mobile_core.AutoForm
import uniffi.bunshn_mobile_core.AutoResult
import uniffi.bunshn_mobile_core.AutoRow
import uniffi.bunshn_mobile_core.AutoWhen
import uniffi.bunshn_mobile_core.AutoWhere
import uniffi.bunshn_mobile_core.Link

/** What the computer in use runs by itself, by project. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AutomationsScreen(app: App, link: Link, version: Int, bar: ToolBar?, onClose: () -> Unit) {
    val core = app.core
    val dictation = app.dictation
    val me = remember { Any() }
    val online = link == Link.Online
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val rows = remember(version) { core.automations() }
    val error = remember(version) { core.error() }
    val canAdd = online && remember(version) { core.canStart() }
    var shown by rememberSaveable { mutableStateOf<String?>(null) }
    // The one whose form is open, "" for a new one.
    var form by rememberSaveable { mutableStateOf<String?>(null) }
    // What a new one should do: it stays when its form is closed.
    var words by rememberSaveable { mutableStateOf("") }
    var delete by remember { mutableStateOf<AutoRow?>(null) }
    if (bar == null) Back { onClose() }
    // Those that work inside a thread come apart, after the others.
    val (inside, own) = rows.partition { it.thread.isNotEmpty() }
    val sorted = own + inside
    // A run's end changes no row, so ask now and then while the screen is open.
    val up = LocalShown.current
    LaunchedEffect(online, rows, shown, up) {
        while (up) {
            core.loadAutomations()
            delay(5_000)
        }
    }
    LocalView.current.keepScreenOn = dictation.listening
    val add = { said: String ->
        if (said.isNotBlank()) words = listOf(words.trimEnd(), said).filter { it.isNotEmpty() }.joinToString(" ")
        form = ""
    }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { if (it) dictation.start("For a new automation", me) { said -> add(said) } }
    DisposableEffect(Unit) { onDispose { dictation.leave(me) } }
    Scaffold(
        topBar = {
            val add = @Composable { if (canAdd) IconButton({ form = "" }) { Icon(painterResource(R.drawable.plus), "New automation") } }
            if (bar != null) bar(app.computerName()) { add() }
            else TopAppBar(
                navigationIcon = { IconButton(onClose) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
                title = {
                    Column {
                        Text("Automations", fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold)
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(painterResource(R.drawable.laptop), null, Modifier.padding(end = 5.dp).size(13.dp), tint = muted)
                            Text(
                                app.computerName(), color = muted, fontSize = 13.sp, lineHeight = 17.sp, maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                },
                actions = { add() },
            )
        },
        bottomBar = {
            Column(
                Modifier.navigationBarsPadding().padding(start = 12.dp, end = 12.dp, bottom = 14.dp), Arrangement.spacedBy(10.dp),
            ) {
                LinkNote(app, link)
                ErrorNote(error)
                if (form == null) {
                    ErrorNote(dictation.error)
                    WritingDown(dictation, null)
                }
                if (dictation.listening && form == null) Recording(dictation) { dictation.done() }
                else if (canAdd) Surface(
                    { form = "" }, Modifier.fillMaxWidth(), shape = RoundedCornerShape(18.dp),
                    color = MaterialTheme.colorScheme.surfaceContainer, border = BorderStroke(1.dp, MaterialTheme.colorScheme.outline),
                ) {
                    Row(Modifier.heightIn(min = 56.dp).padding(start = 18.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            words.ifBlank { "Say what should run" }, Modifier.weight(1f).padding(end = 8.dp), muted,
                            maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                        FilledIconButton(
                            { mic.launch(Manifest.permission.RECORD_AUDIO) }, Modifier.size(44.dp), !dictation.writing,
                        ) { Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(20.dp)) }
                    }
                }
            }
        },
    ) { inner ->
        LazyColumn(Modifier.padding(inner).fillMaxSize()) {
            itemsIndexed(sorted, { _, it -> it.id }) { i, row ->
                val group = { r: AutoRow -> if (r.thread.isEmpty()) r.project else "Threads · deleted when the thread is settled" }
                if (i == 0 || group(sorted[i - 1]) != group(row)) Text(
                    group(row), Modifier.padding(start = 20.dp, end = 20.dp, top = if (i == 0) 8.dp else 26.dp, bottom = 6.dp),
                    color = muted, fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodySmall,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                AutomationRow(row, online, { shown = row.id }) { core.switchAutomation(row.id, it) }
            }
        }
        if (rows.isEmpty()) Box(Modifier.padding(inner).fillMaxSize(), Alignment.Center) {
            if (link == Link.Connecting) Spinner(24.dp) else Text("No automations", color = muted)
        }
    }
    shown?.let { id ->
        ShownAutomation(app, id, online, version, { form = id }, { delete = it }, { shown = null }, onClose)
    }
    form?.let { id ->
        // The form of one that is gone closes.
        val start = remember(id) { core.automationForm(id, "") }
        if (start == null) form = null
        else AutomationForm(app, start, online, version, if (id == "") words else null, { words = it }) { form = null }
    }
    delete?.let { row ->
        AlertDialog(
            { delete = null }, title = { Text("Delete “${row.name}”?") },
            confirmButton = {
                val red = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)
                TextButton({
                    delete = null
                    core.deleteAutomation(row.id)
                }, colors = red) { Text("Delete") }
            },
            dismissButton = { TextButton({ delete = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun AutomationRow(row: AutoRow, online: Boolean, onOpen: () -> Unit, onSwitch: (Boolean) -> Unit) {
    val colours = MaterialTheme.colorScheme
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onOpen).padding(start = 20.dp, end = 20.dp, top = 12.dp, bottom = 14.dp),
        Arrangement.spacedBy(14.dp), Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                row.name, color = if (row.on) colours.onSurface else colours.onSurfaceVariant,
                fontWeight = if (row.on) FontWeight.Medium else FontWeight.Normal, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
            if (row.thread.isNotEmpty()) Text(
                "In “${row.thread}”", color = colours.onSurfaceVariant, fontSize = 14.sp, lineHeight = 19.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            Text(row.`when`, color = colours.onSurfaceVariant, fontSize = 14.sp, lineHeight = 19.sp)
            row.result?.let { Outcome(it, row.last, 2) }
            // With no run listed, why it could not start.
            if (row.result == null) Failure(row.error, 2)
        }
        // Not while nobody would hear it.
        if (online) Switch(row.on, onSwitch, Modifier.semantics { contentDescription = row.name })
    }
    HorizontalDivider(Modifier.padding(start = 20.dp), color = colours.outlineVariant)
}

@Composable
private fun Failure(error: String, lines: Int) {
    if (error.isEmpty()) return
    val red = MaterialTheme.colorScheme.error
    Row(Modifier.padding(top = 2.dp), Arrangement.spacedBy(7.dp)) {
        Icon(painterResource(R.drawable.circle_alert), null, Modifier.padding(top = 3.dp).size(13.dp), tint = red)
        Text(error, color = red, fontSize = 14.sp, lineHeight = 19.sp, maxLines = lines, overflow = TextOverflow.Ellipsis)
    }
}

/** How a run went, and what it said. */
@Composable
private fun Outcome(result: AutoResult, said: String, lines: Int, modifier: Modifier = Modifier) {
    val colours = MaterialTheme.colorScheme
    val (icon, colour) = when (result) {
        AutoResult.WORKING -> R.drawable.circle to colours.onSurfaceVariant
        AutoResult.WELL -> R.drawable.circle_check to colours.primary
        AutoResult.ASKS -> R.drawable.circle_alert to colours.tertiary
        AutoResult.FAILED -> R.drawable.circle_alert to colours.error
    }
    Row(modifier.padding(top = 2.dp), Arrangement.spacedBy(7.dp)) {
        Icon(painterResource(icon), result.name.lowercase(), Modifier.padding(top = 3.dp).size(13.dp), tint = colour)
        Text(said, color = colours.onSurfaceVariant, fontSize = 14.sp, lineHeight = 19.sp, maxLines = lines, overflow = TextOverflow.Ellipsis)
    }
}

/** One of them, and what can be done with it. */
@Composable
private fun ShownAutomation(
    app: App, id: String, online: Boolean, version: Int, onEdit: () -> Unit, onDelete: (AutoRow) -> Unit, onClose: () -> Unit,
    onLeave: () -> Unit,
) {
    // It may be deleted elsewhere.
    val its = remember(version, id) { app.core.automation(id) } ?: return onClose()
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    Sheet(onClose) { close ->
        Text(its.row.name, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 3, overflow = TextOverflow.Ellipsis)
        Text(its.row.`when`, Modifier.padding(top = 2.dp), muted, fontSize = 14.sp, lineHeight = 19.sp)
        Text(its.place, color = muted, fontSize = 14.sp, lineHeight = 19.sp)
        if (its.runs.isEmpty()) Failure(its.row.error, 6)
        Column(Modifier.weight(1f, fill = false).padding(vertical = 14.dp).verticalScroll(rememberScrollState())) {
            Text(its.text)
            if (its.runs.isNotEmpty()) Heading("Runs")
            for (run in its.runs) Outcome(
                run.result, "${run.`when`} · ${run.said}", 2,
                Modifier.fillMaxWidth().clickable(enabled = run.thread.isNotEmpty()) {
                    close()
                    app.open(run.thread)
                    onLeave()
                }.padding(vertical = 8.dp),
            )
        }
        its.settles?.let { on ->
            Row(
                Modifier.fillMaxWidth().padding(bottom = 10.dp).toggleable(on, online, Role.Switch) {
                    app.core.setAutomationSettles(id, it)
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Settle a run that ended well and asks nothing", Modifier.weight(1f).padding(end = 12.dp), fontSize = 14.sp)
                Switch(on, null, enabled = online)
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        SheetLine(R.drawable.play, "Run now", online) {
            app.core.runAutomation(id)
            close()
        }
        if (its.editable) SheetLine(R.drawable.pencil, "Edit", online) {
            onEdit()
            onClose()
        }
        SheetLine(R.drawable.trash, "Delete", online) {
            onDelete(its.row)
            onClose()
        }
    }
}

private val DAYS = listOf("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday")
private val UNITS = listOf("Minutes" to 1L, "Hours" to 60L, "Days" to 1440L)

/** Where the form points to, as text that Android can keep. */
private fun AutoWhere.id() = when (this) {
    is AutoWhere.New -> project
    is AutoWhere.Same -> thread
    is AutoWhere.Under -> thread
}

/** What should run, when and where. `words` is the text of a new one, which outlives the form. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AutomationForm(
    app: App, start: AutoForm, online: Boolean, version: Int, words: String?, onWords: (String) -> Unit, onClose: () -> Unit,
) = Sheet(onClose) { close ->
    val core = app.core
    val colours = MaterialTheme.colorScheme
    val muted = colours.onSurfaceVariant
    val dictation = app.dictation
    val me = remember { Any() }
    val scope = rememberCoroutineScope()
    val keyboard = LocalSoftwareKeyboardController.current
    val isNew = start.isNew
    // The same when the phone is turned: a second Save is of the same one.
    val id by rememberSaveable { mutableStateOf(start.id) }
    var edited by rememberSaveable { mutableStateOf(start.text) }
    val text = words ?: edited
    val type = { it: String -> if (words == null) edited = it else onWords(it) }
    val daily = start.`when` as? AutoWhen.Daily
    val every = (start.`when` as? AutoWhen.Every)?.minutes?.toLong() ?: 60
    var isDaily by rememberSaveable { mutableStateOf(daily != null) }
    var minute by rememberSaveable { mutableIntStateOf(daily?.minute?.toInt() ?: (8 * 60)) }
    var days by rememberSaveable { mutableIntStateOf(daily?.days?.toInt() ?: 0x1f) }
    var unit by rememberSaveable { mutableIntStateOf(UNITS.indexOfLast { every % it.second == 0L }) }
    var count by rememberSaveable { mutableStateOf((every / UNITS[unit].second).toString()) }
    // 0: a new thread each time, 1: the same one, 2: a new sub-thread.
    val kind = when (start.target) {
        is AutoWhere.New -> 0
        is AutoWhere.Same -> 1
        is AutoWhere.Under -> 2
    }
    var where by rememberSaveable { mutableIntStateOf(kind) }
    var project by rememberSaveable {
        mutableStateOf((start.target as? AutoWhere.New ?: core.automationForm("", "")?.target)?.id() ?: "")
    }
    var thread by rememberSaveable {
        mutableStateOf(if (kind == 1) start.target.id() else core.automationPicks(AutoWhere.Same(""), "").firstOrNull()?.id ?: "")
    }
    var choosing by remember { mutableStateOf(false) }
    var timing by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    Holds(true)
    val target = { kind: Int ->
        when (kind) {
            0 -> AutoWhere.New(project)
            1 -> AutoWhere.Same(thread)
            else -> start.target
        }
    }
    val form = AutoForm(
        id, isNew, text,
        if (isDaily) AutoWhen.Daily(minute.toUShort(), days.toUByte())
        else AutoWhen.Every(((count.toLongOrNull() ?: 0L) * UNITS[unit].second).coerceIn(0, Int.MAX_VALUE.toLong()).toUInt()),
        target(where),
    )
    val says = remember(version, form) { core.automationSays(form) }
    val mic = rememberLauncherForActivityResult(RequestPermission()) { ok ->
        if (ok) dictation.start("For the automation", me) { said -> type(listOf(text.trimEnd(), said).filter { it.isNotEmpty() }.joinToString(" ")) }
    }
    DisposableEffect(Unit) { onDispose { dictation.leave(me) } }
    val save = { run: Boolean ->
        saving = true
        error = ""
        scope.launch {
            try {
                core.saveAutomation(form, run)
                if (isNew) onWords("")
                close()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = why(e)
            } finally {
                saving = false
            }
        }
        Unit
    }

    Text(if (isNew) "New automation" else "Edit automation", Modifier.padding(bottom = 12.dp), fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
        Column(
            Modifier.fillMaxWidth().border(1.dp, colours.outline, RoundedCornerShape(8.dp))
                .padding(start = 11.dp, top = 11.dp, end = 5.dp, bottom = 5.dp),
        ) {
            Typing(text, type, "What should run", Modifier.fillMaxWidth(), Modifier.heightIn(min = 56.dp).padding(end = 6.dp), 15.sp, maxLines = 8)
            IconButton({
                keyboard?.hide()
                mic.launch(Manifest.permission.RECORD_AUDIO)
            }, Modifier.align(Alignment.End).size(40.dp), !dictation.listening && !dictation.writing) {
                Icon(painterResource(R.drawable.mic), "Dictate", Modifier.size(20.dp), tint = muted)
            }
        }
        Heading("When")
        FlowRow(Modifier.fillMaxWidth(), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
            Kind("Daily", isDaily) { isDaily = true }
            Kind("At intervals", !isDaily) { isDaily = false }
            if (isDaily) Box(
                Modifier.clip(RoundedCornerShape(8.dp)).border(1.dp, colours.outline, RoundedCornerShape(8.dp))
                    .clickable(onClickLabel = "Change", role = Role.Button) { timing = true }.heightIn(min = 36.dp).padding(horizontal = 22.dp),
                Alignment.Center,
            ) { Text("%02d:%02d".format(minute / 60, minute % 60), fontWeight = FontWeight.Medium) }
        }
        if (isDaily) {
            FlowRow(Modifier.fillMaxWidth().padding(top = 12.dp), Arrangement.spacedBy(12.dp), Arrangement.spacedBy(10.dp)) {
                for ((i, day) in DAYS.withIndex()) {
                    val on = days and (1 shl i) != 0
                    Box(
                        Modifier.size(DAY).clip(CircleShape).background(if (on) colours.primary else Color.Transparent)
                            .border(1.dp, if (on) colours.primary else colours.outline, CircleShape)
                            .toggleable(on, role = Role.Checkbox) { days = days xor (1 shl i) }.semantics { contentDescription = day },
                        Alignment.Center,
                    ) {
                        Text(
                            day.take(1), Modifier.clearAndSetSemantics {}, if (on) colours.onPrimary else muted, fontSize = 15.sp,
                            fontWeight = if (on) FontWeight.Medium else null,
                        )
                    }
                }
            }
        } else FlowRow(Modifier.padding(top = 12.dp), Arrangement.spacedBy(8.dp), Arrangement.spacedBy(8.dp)) {
            Field(count, { count = it.filter(Char::isDigit).take(6) }, "60", Modifier.width(72.dp))
            for ((i, its) in UNITS.withIndex()) Kind(its.first, unit == i) { unit = i }
        }
        val under = listOfNotNull(
            if (isDaily) "By the clock of ${app.computerName()}" + (if (says.here.isEmpty()) "." else ": ${says.here} where you are.") else null,
            "It does not run while the computer sleeps.",
        ).joinToString(" ")
        Text(under, Modifier.padding(top = 10.dp), muted, fontSize = 13.sp, lineHeight = 18.sp)
        Heading("Where")
        val line = @Composable { its: Int, name: String ->
            val of = remember(version, project, thread) { core.automationSays(form.copy(target = target(its))).place }
            Pickable(name, where == its, if (its == 0 && of.isNotEmpty()) "In $of" else of, {
                if (its < 2) IconButton({
                    where = its
                    choosing = true
                }, Modifier.size(40.dp)) {
                    Icon(
                        painterResource(R.drawable.chevron_right), if (its == 0) "Choose a project" else "Choose a thread",
                        Modifier.size(16.dp), tint = muted,
                    )
                }
            }) {
                where = its
                if (of.isEmpty()) choosing = true
            }
        }
        line(0, "A new thread each time")
        line(1, "Always the same thread")
        if (kind == 2) line(2, "A new sub-thread each time")
        HorizontalDivider(Modifier.padding(vertical = 14.dp), color = colours.outlineVariant)
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(painterResource(R.drawable.shield_check), null, Modifier.padding(top = 2.dp).size(18.dp), tint = muted)
            Column {
                if (says.like.isNotEmpty()) Text(says.like, fontSize = 15.sp, lineHeight = 21.sp)
                Text(says.agent, color = if (says.like.isEmpty()) colours.onSurface else muted, fontSize = 14.sp, lineHeight = 19.sp)
            }
        }
    }
    Column(Modifier.imePadding().padding(top = 14.dp), Arrangement.spacedBy(10.dp)) {
        ErrorNote(dictation.error)
        WritingDown(dictation, null)
        if (dictation.listening) {
            Recording(dictation) { dictation.done() }
            return@Column
        }
        ErrorNote(error)
        if (says.wrong.isNotEmpty()) Text(says.wrong, color = colours.error, fontSize = 14.sp)
        Text(
            if (says.alone) "It works while you are away, and does everything without asking."
            else "It works while you are away. What it may not do alone waits for you as a notification.",
            color = if (says.alone) colours.tertiary else muted, fontSize = 13.sp, lineHeight = 18.sp,
        )
        val ready = online && !saving && says.wrong.isEmpty() && text.isNotBlank() && !dictation.writing
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Primary("Save", ready) { save(false) }
            Secondary("Save and run now", ready) { save(true) }
        }
    }

    if (timing) At(minute, { timing = false }) { minute = it }
    if (choosing) Choose(app, target(where), version, { choosing = false }) { if (where == 0) project = it else thread = it }
}

private val DAY = 38.dp

@Composable
private fun Heading(text: String) = Text(
    text, Modifier.padding(top = 18.dp, bottom = 8.dp), MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 14.sp,
    fontWeight = FontWeight.Medium,
)

/** One of a few. */
@Composable
private fun Kind(text: String, on: Boolean, onPick: () -> Unit) {
    val colours = MaterialTheme.colorScheme
    Box(
        Modifier.clip(CircleShape).background(if (on) colours.surfaceContainerHighest else Color.Transparent)
            .border(1.dp, if (on) colours.outline else colours.outlineVariant, CircleShape)
            .selectable(on, role = Role.RadioButton, onClick = onPick).heightIn(min = 36.dp).padding(horizontal = 13.dp),
        Alignment.Center,
    ) { Text(text, fontSize = 14.5.sp) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun At(minute: Int, onClose: () -> Unit, onPick: (Int) -> Unit) {
    val state = rememberTimePickerState(minute / 60, minute % 60, is24Hour = true)
    AlertDialog(
        onClose, text = { Column(Modifier.verticalScroll(rememberScrollState())) { TimePicker(state) } },
        confirmButton = {
            TextButton({
                onPick(state.hour * 60 + state.minute)
                onClose()
            }) { Text("OK") }
        },
        dismissButton = { TextButton(onClose) { Text("Cancel") } },
    )
}

/** The projects, or the threads, that an automation can be for. */
@Composable
private fun Choose(app: App, now: AutoWhere, version: Int, onClose: () -> Unit, onPick: (String) -> Unit) = Sheet(onClose) { close ->
    var search by remember { mutableStateOf("") }
    val all = remember(version, search) { app.core.automationPicks(now, search) }
    Field(search, { search = it }, "Search", Modifier.fillMaxWidth().padding(bottom = 8.dp))
    LazyColumn(Modifier.weight(1f, fill = false).imePadding()) {
        items(all, { it.id }) {
            Pickable(it.name, it.on) {
                onPick(it.id)
                close()
            }
        }
    }
}
