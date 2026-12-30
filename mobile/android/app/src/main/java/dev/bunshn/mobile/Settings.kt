package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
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

/** A value of a setting; `hint` where its name is not enough. */
private class Option<T>(val value: T, val name: String, val hint: String = "")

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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(app: App, version: Int, onBack: () -> Unit) {
    val prefs = app.prefs
    val computers = remember(version) { app.core.computers() }
    var rename by remember { mutableStateOf<ComputerInfo?>(null) }
    var unpair by remember { mutableStateOf<ComputerInfo?>(null) }
    var keeps by remember { mutableStateOf(app.core.keepsChats()) }
    var cleared by remember { mutableStateOf(false) }
    var licences by remember { mutableStateOf(false) }
    var memory by rememberSaveable { mutableStateOf(false) }
    if (memory) return MemoryScreen(app, version, { memory = false }) {
        app.core.open(it)
        onBack()
    }
    var skills by rememberSaveable { mutableStateOf(false) }
    if (skills) return SkillsScreen(app, version) { skills = false }
    BackHandler(onBack = onBack)
    Scaffold(topBar = {
        TopAppBar(
            {}, navigationIcon = { IconButton(onBack) { Icon(painterResource(R.drawable.arrow_left), "Back") } },
        )
    }) { inner ->
        Column(
            Modifier.padding(inner).fillMaxSize().verticalScroll(rememberScrollState())
                .padding(start = 18.dp, end = 18.dp, bottom = 20.dp),
        ) {
            Row(Modifier.padding(top = 6.dp, bottom = 16.dp), Arrangement.spacedBy(10.dp)) {
                Theme(prefs, "light", "Light")
                Theme(prefs, "dark", "Dark")
                Theme(prefs, "system", "System")
            }
            Row(Modifier.padding(bottom = 10.dp), Arrangement.spacedBy(18.dp)) {
                Palette(prefs, "ai", "Ai")
                Palette(prefs, "sumi", "Sumi")
                Palette(prefs, "catppuccin", "Catppuccin")
            }

            Gap()
            Choice("Font", FONTS, prefs.font) { prefs.font = it }
            Choice("Reply font", REPLY_FONTS, prefs.replyFont) { prefs.replyFont = it }
            Choice("Code font", CODE_FONTS, prefs.codeFont) { prefs.codeFont = it }
            Choice("Text size", SIZES, prefs.textScale) { prefs.textScale = it }
            Choice("Group threads", GROUPS, prefs.group) { prefs.group = it }
            Choice("Agent's work", DETAILS, prefs.detail) { prefs.detail = it }
            Toggle("Open what the agent shows", prefs.openShown, "At once, while you read its chat. Off: a strip says what there is") {
                prefs.openShown = it
            }

            Gap()
            Toggle("Notify when a turn ends", prefs.notifyFinished, "Questions always notify") {
                prefs.notifyFinished = it
            }
            Toggle("Thread titles on the widget", prefs.widgetTitles, "Off, it shows only how many") {
                prefs.widgetTitles = it
                // Also while the computer is away: titles must not stay.
                app.widgets.draw()
            }
            LaunchedEffect(prefs.theme, prefs.palette) { app.widgets.redraw() }

            Gap()
            var unread by remember { mutableStateOf("") }
            Toggle("Read replies aloud", prefs.readAloud, unread.ifEmpty { "In English, by your computer" }) {
                unread = ""
                app.readAloud(it) { why -> unread = why }
            }
            if (app.voiceAsk) VoiceDialog(app, version)
            Toggle("Start with the mic", prefs.voiceFirst) { prefs.voiceFirst = it }
            Toggle("Send dictation at once", prefs.sendDictation) { prefs.sendDictation = it }
            Choice("Tidy dictation", POLISH, prefs.polish) { prefs.polish = it }
            if (prefs.polish == "custom") Field(
                prefs.polishCustom, { prefs.polishCustom = it }, "Instruction",
                Modifier.fillMaxWidth().padding(bottom = 10.dp),
            )
            Choice("Microphone", MICS, prefs.mic) { prefs.mic = it }

            Gap()
            Setting("Memory", Modifier.clickable { memory = true }, "What agents noted for later ones") {
                Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(15.dp))
            }
            Setting("Skills", Modifier.clickable { skills = true }, "What the agents on your computer can do") {
                Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(15.dp))
            }
            Toggle("Keep chats on this phone", keeps, "The text of the last 14 days, to read while your computer is away") {
                app.core.keepChats(it)
                keeps = app.core.keepsChats()
                cleared = false
            }
            if (keeps) Setting("Chats on this phone") {
                TextButton({
                    app.core.clearChats()
                    cleared = true
                }, enabled = !cleared) { Text(if (cleared) "Cleared" else "Clear") }
            }

            Gap()
            for (its in computers) {
                // Who looks for the cause of "Offline" finds it here.
                Setting(its.name, hint = its.hint((its.link as? Link.Offline)?.why)) {
                    IconButton({ rename = its }) {
                        Icon(painterResource(R.drawable.pencil), "Rename ${its.name}", Modifier.size(18.dp))
                    }
                    TextButton({ unpair = its }) { Text("Unpair") }
                }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            AddComputer {
                app.addComputer()
                if (app.pairing) onBack()
            }

            Gap()
            Setting("Version ${app.update.installed}", hint = app.update.line()) { app.update.Button() }
            Setting("What's new", Modifier.clickable { app.news.open = true }) {
                Icon(painterResource(R.drawable.chevron_right), null, Modifier.size(15.dp))
            }
            Toggle("Update automatically", prefs.autoUpdate, "Off: it only says when there is one") {
                prefs.autoUpdate = it
                if (it) app.update.carryOn()
            }

            Gap()
            Setting("Licences", Modifier.clickable { licences = true }) {}
        }
    }
    if (licences) Licences { licences = false }
    rename?.let { its -> Rename(its.name, { rename = null }, empty = true) { app.core.renameComputer(its.id, it) } }
    unpair?.let { its ->
        val unsent = remember(its.id) { app.core.hasUnsent(its.id) }
        AlertDialog(
            onDismissRequest = { unpair = null },
            title = { Text("Unpair ${its.name}?") },
            text = {
                Text(
                    (if (unsent) "You have not sent everything you wrote, said or attached for it: that is lost. " else "") +
                        "Its chats are deleted from this phone. To pair again, show a new code on that computer.",
                )
            },
            confirmButton = {
                TextButton({
                    unpair = null
                    if (!app.busy()) {
                        app.core.forget(its.id)
                        if (app.core.computers().isEmpty()) onBack()
                    }
                }) { Text("Unpair") }
            },
            dismissButton = { TextButton({ unpair = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun Gap() = Spacer(Modifier.height(14.dp))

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
        Text(name, Modifier.padding(top = 5.dp, bottom = 6.dp), fontSize = 14.sp)
    }
}

/** A palette as its background and its accent. */
@Composable
private fun Palette(prefs: Prefs, id: String, name: String) {
    val on = prefs.palette == id
    val colours = MaterialTheme.colorScheme
    val paint = paint(id, prefs.isDark())
    Row(
        Modifier.selectable(on, role = Role.RadioButton) { prefs.palette = id },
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

/** A line of the settings: what it is about, and what is set. */
@Composable
private fun Setting(
    label: String, modifier: Modifier = Modifier, hint: String = "", value: @Composable RowScope.() -> Unit,
) {
    val colours = MaterialTheme.colorScheme
    HorizontalDivider(color = colours.outlineVariant)
    Row(
        modifier.fillMaxWidth().heightIn(min = 46.dp).padding(vertical = if (hint.isEmpty()) 0.dp else 6.dp),
        Arrangement.spacedBy(6.dp), Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(label)
            if (hint.isNotEmpty()) Text(hint, color = colours.onSurfaceVariant, fontSize = 13.sp, lineHeight = 17.sp)
        }
        value()
    }
}

@Composable
private fun Toggle(label: String, on: Boolean, hint: String = "", onChange: (Boolean) -> Unit) =
    Setting(label, Modifier.toggleable(on, role = Role.Switch, onValueChange = onChange), hint) { Switch(on, null) }

/** A setting with a few values: a tap lists them. */
@Composable
private fun <T> Choice(label: String, options: List<Option<T>>, value: T, onPick: (T) -> Unit) {
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    var open by remember { mutableStateOf(false) }
    Setting(label, Modifier.clickable(onClickLabel = "Change") { open = true }) {
        Text(options.firstOrNull { it.value == value }?.name ?: "", color = muted, fontSize = 15.sp)
        Icon(painterResource(R.drawable.chevron_down), null, Modifier.size(15.dp), tint = muted)
    }
    if (open) Sheet({ open = false }) { close ->
        for (its in options) Pickable(its.name, its.value == value, its.hint) {
            onPick(its.value)
            close()
        }
    }
}
