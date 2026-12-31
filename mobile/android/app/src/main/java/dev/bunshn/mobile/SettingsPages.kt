package dev.bunshn.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.bunshn_mobile_core.ComputerInfo
import uniffi.bunshn_mobile_core.Detail
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.detailWords

private val FONTS = listOf(Option("inter", "Inter"), Option("default", "System"), Option("serif", "Serif"), Option("mono", "Mono"))
private val CODE_FONTS = listOf(Option("jetbrains", "JetBrains Mono"), Option("system", "System"))
private val REPLY_FONTS = listOf(Option("noto", "Noto Serif"), Option("app", "Same as Font"))
private val SIZES = listOf(Option(0.85f, "Small"), Option(1f, "Normal"), Option(1.15f, "Large"), Option(1.3f, "Huge"))
private val GROUPS = listOf(Option("none", "None"), Option("projects", "Project"))
private val DETAILS = listOf("all" to Detail.SHOW_ALL, "summarised" to Detail.SUMMARISED, "minimal" to Detail.MINIMAL)
    .map { (name, detail) -> detailWords(detail).let { Option(name, it.label, it.about) } }
private val POLISH = listOf(
    Option("verbatim", "Off", "The words as heard"),
    Option("clean", "Clean up", "No fillers and false starts, better punctuation"),
    Option("prompt", "Agent prompt", "A clear instruction for an agent"),
    Option("concise", "Concise", "Shorter, with the same meaning"),
    Option("custom", "Custom", "Your own instruction"),
)
private val MICS = listOf(
    Option("auto", "Auto"), Option("phone", "Phone"), Option("wired", "Wired"), Option("bluetooth", "Bluetooth"),
)

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AppearancePage(app: App, onBack: () -> Unit) = SettingsPage("Appearance", onBack) {
    val prefs = app.prefs
    LaunchedEffect(prefs.theme, prefs.palette) { app.widgets.redraw() }
    Group("Look") {
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
        Row(Modifier.padding(top = 12.dp, bottom = 12.dp), Arrangement.spacedBy(10.dp)) {
            Theme(prefs, "light", "Light")
            Theme(prefs, "dark", "Dark")
            Theme(prefs, "system", "System")
        }
        FlowRow(Modifier.padding(bottom = 8.dp), Arrangement.spacedBy(18.dp)) {
            Palette(prefs, "ai", "Ai")
            Palette(prefs, "sumi", "Sumi")
            Palette(prefs, "catppuccin", "Catppuccin")
        }
    }
    Group("Text") {
        Choice("Text size", SIZES, prefs.textScale) { prefs.textScale = it }
        Choice("Reply font", REPLY_FONTS, prefs.replyFont) { prefs.replyFont = it }
        Choice("Font", FONTS, prefs.font) { prefs.font = it }
        Choice("Code font", CODE_FONTS, prefs.codeFont) { prefs.codeFont = it }
    }
}

/** `keeps` is the core's, so the first screen is told when it changes. */
@Composable
fun ChatsPage(app: App, onBack: () -> Unit) = SettingsPage("Chats", onBack) {
    val prefs = app.prefs
    var keeps by remember { mutableStateOf(app.core.keepsChats()) }
    var cleared by remember { mutableStateOf(false) }
    Group("Thread list") {
        Choice("Group threads", GROUPS, prefs.group) { prefs.group = it }
    }
    Group("In a chat") {
        Choice("Agent's work", DETAILS, prefs.detail) { prefs.detail = it }
        Toggle("Open what the agent shows", prefs.openShown, "At once, while you read its chat. Off: a strip says what there is") {
            prefs.openShown = it
        }
    }
    Group("On this phone") {
        Toggle("Keep chats on this phone", keeps, "The text of the last 14 days, to read while your computer is away") {
            app.core.keepChats(it)
            keeps = app.core.keepsChats()
            cleared = false
        }
        if (keeps) Setting("Clear the chats") {
            TextButton({
                app.core.clearChats()
                cleared = true
            }, enabled = !cleared) { Text(if (cleared) "Cleared" else "Clear") }
        }
    }
}

@Composable
fun NotificationsPage(app: App, onBack: () -> Unit) = SettingsPage("Notifications", onBack) {
    val prefs = app.prefs
    Group("Tell me when") {
        Toggle("A turn is finished", prefs.notifyFinished, "Questions always notify") { prefs.notifyFinished = it }
    }
    Group("Widget") {
        Toggle("Thread titles on the widget", prefs.widgetTitles, "Off, it shows only how many") {
            prefs.widgetTitles = it
            // Also while the computer is away: titles must not stay.
            app.widgets.draw()
        }
    }
}

@Composable
fun VoicePage(app: App, version: Int, onBack: () -> Unit) = SettingsPage("Voice", onBack) {
    val prefs = app.prefs
    Group("Dictation") {
        Toggle("Start with the mic", prefs.voiceFirst, "A chat opens with the mic, not the text box") { prefs.voiceFirst = it }
        Toggle("Send at once", prefs.sendDictation, "Off: you see the words first") { prefs.sendDictation = it }
        Choice("Tidy dictation", POLISH, prefs.polish, POLISH.find { it.value == prefs.polish }?.hint ?: "") {
            prefs.polish = it
        }
        if (prefs.polish == "custom") Field(
            prefs.polishCustom, { prefs.polishCustom = it }, "Instruction",
            Modifier.fillMaxWidth().padding(bottom = 10.dp),
        )
        Choice("Microphone", MICS, prefs.mic) { prefs.mic = it }
    }
    Group("Reading aloud") {
        var unread by remember { mutableStateOf("") }
        Toggle("Read replies aloud", prefs.readAloud, unread.ifEmpty { "In English, by the computer of the chat" }) {
            unread = ""
            app.readAloud(it) { why -> unread = why }
        }
    }
    if (app.voiceAsk) VoiceDialog(app, version)
}

@Composable
fun AboutPage(app: App, onBack: () -> Unit) {
    var licences by rememberSaveable { mutableStateOf(false) }
    SettingsPage("About and updates", onBack) {
        Group("Updates") {
            Setting("Version ${app.update.installed}", hint = app.update.line()) { app.update.Button() }
            Nav("What's new", { app.news.open = true })
            Toggle("Update automatically", app.prefs.autoUpdate, "Off: it only says when there is one") {
                app.prefs.autoUpdate = it
                if (it) app.update.carryOn()
            }
        }
        Group("About") {
            Nav("Licences", { licences = true })
        }
    }
    if (licences) Licences { licences = false }
}

/** The projects of the computer in use: a tap has the sheet of the thread list's folder button. */
@Composable
fun ProjectsPage(app: App, version: Int, onBack: () -> Unit) {
    val online = remember(version) { app.core.link() } == Link.Online
    val projects = remember(version) { app.core.folderProjects() }
    var folders by rememberSaveable { mutableStateOf<String?>(null) }
    SettingsPage("Projects", onBack, { ComputerPicker(app, version) }) {
        if (!online) Note(R.drawable.cloud_off, "${app.computerName()} is away")
        if (projects.isEmpty()) Text(
            "No projects", Modifier.padding(top = 20.dp), MaterialTheme.colorScheme.onSurfaceVariant,
        ) else Group("Folders and requests") {
            for (its in projects) Nav(its.name, { folders = its.id }, icon = R.drawable.folder)
        }
    }
    folders?.let { ProjectFolders(app, it, online) { folders = null } }
}

/** All that is about one computer. `onGone` once the phone has forgotten it. */
@Composable
fun ComputerPage(app: App, its: ComputerInfo, onBack: () -> Unit, onGone: () -> Unit) {
    var rename by remember { mutableStateOf(false) }
    var unpair by remember { mutableStateOf(false) }
    val colours = MaterialTheme.colorScheme
    val away = its.link != Link.Online
    SettingsPage(its.name, onBack) {
        Row(Modifier.padding(top = 4.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
            LinkDot(its.link, said = true)
            Text(its.link.word(), color = colours.onSurfaceVariant, fontSize = 14.sp)
        }
        // Who looks for the cause of "Offline" finds it here.
        its.wrong((its.link as? Link.Offline)?.why)?.let {
            Text(it, color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp)
        }
        Group("Computer") {
            Setting("Name", Modifier.clickable(onClickLabel = "Rename", role = Role.Button) { rename = true }) {
                Text(its.name, color = colours.onSurfaceVariant, fontSize = 15.sp)
                Icon(painterResource(R.drawable.pencil), null, Modifier.size(16.dp), tint = colours.onSurfaceVariant)
            }
            Info("Address", its.address)
            Info("Bunshn on it", its.version.ifEmpty { "Not known while away" }, grey = away)
        }
        Spacer(Modifier.height(24.dp))
        Setting(
            "Unpair this phone", Modifier.clickable(role = Role.Button) { unpair = true },
            "Deletes its chats from this phone", colour = colours.error,
        )
        HorizontalDivider(color = colours.outlineVariant)
    }
    if (rename) Rename(its.name, { rename = false }, empty = true) { app.core.renameComputer(its.id, it) }
    if (unpair) {
        val unsent = remember(its.id) { app.core.hasUnsent(its.id) }
        AlertDialog(
            onDismissRequest = { unpair = false },
            title = { Text("Unpair ${its.name}?") },
            text = {
                Text(
                    (if (unsent) "You have not sent everything you wrote, said or attached for it: that is lost. " else "") +
                        "Its chats are deleted from this phone. To pair again, show a new code on that computer.",
                )
            },
            confirmButton = {
                TextButton({
                    unpair = false
                    if (!app.busy()) {
                        app.core.forget(its.id)
                        onGone()
                    }
                }) { Text("Unpair") }
            },
            dismissButton = { TextButton({ unpair = false }) { Text("Cancel") } },
        )
    }
}

/** A theme as a small picture of the app in it. */
@Composable
private fun RowScope.Theme(prefs: Prefs, id: String, name: String) {
    val on = prefs.theme == id
    val colours = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(12.dp)
    Column(
        Modifier.weight(1f).clip(shape).border(1.5.dp, if (on) colours.primary else colours.outlineVariant, shape)
            .selectable(on, role = Role.RadioButton) { prefs.theme = id },
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Row(Modifier.height(66.dp)) {
            for (dark in listOf(false, true)) if (id == "system" || dark == (id == "dark")) {
                val paint = paint(prefs.palette, dark)
                val line = @Composable { width: Float, alpha: Float ->
                    Box(Modifier.fillMaxWidth(width).height(5.dp).background(paint("muted-fg").copy(alpha), CircleShape))
                }
                Column(
                    Modifier.weight(1f).fillMaxHeight().background(paint("background"))
                        .padding(horizontal = 8.dp, vertical = 10.dp),
                    Arrangement.spacedBy(5.dp),
                ) {
                    line(.75f, 1f)
                    line(.5f, .6f)
                    Spacer(Modifier.weight(1f))
                    Box(Modifier.fillMaxWidth().height(9.dp).border(1.dp, paint("input"), CircleShape))
                }
            }
        }
        // Three share the width: a name must not break in the middle.
        Text(name, Modifier.padding(top = 5.dp, bottom = 6.dp), fontSize = capped(14.sp, 20.dp), maxLines = 1)
    }
}

/** A palette as its background and its accent. */
@Composable
private fun Palette(prefs: Prefs, id: String, name: String) {
    val on = prefs.palette == id
    val colours = MaterialTheme.colorScheme
    val paint = paint(id, prefs.isDark())
    Row(
        Modifier.selectable(on, role = Role.RadioButton) { prefs.palette = id }.heightIn(min = 48.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        Box(
            Modifier.border(2.dp, if (on) colours.primary else Color.Transparent, CircleShape).padding(4.dp).size(26.dp)
                .background(Brush.linearGradient(.5f to paint("background"), .5f to paint("primary")), CircleShape)
                .border(1.dp, colours.outline, CircleShape),
        )
        Text(name, fontSize = 14.sp)
    }
}
