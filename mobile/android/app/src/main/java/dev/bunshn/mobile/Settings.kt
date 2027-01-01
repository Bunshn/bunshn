package dev.bunshn.mobile

import androidx.compose.foundation.clickable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import uniffi.bunshn_mobile_core.Chosen
import uniffi.bunshn_mobile_core.ComputerInfo
import uniffi.bunshn_mobile_core.Detail
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.settingsSummaries

/** The page of a computer is this and its id. */
private const val COMPUTER_PAGE = "computer:"

/** The settings: a first screen with all their pages, each one level below it. */
@Composable
fun SettingsScreen(app: App, version: Int, onBack: () -> Unit) {
    var page by rememberSaveable { mutableStateOf("") }
    // Back on a page, it is where it was.
    val pages = rememberSaveableStateHolder()
    val computers = remember(version) { app.core.computers() }
    val back = { page = "" }
    // Pages about the computer in use start anew with another one.
    val using = computers.find { it.current }?.id
    // Asked for on the Voice page, and the answer may come after it is left.
    if (app.voiceAsk) VoiceDialog(app, version)
    pages.SaveableStateProvider(page) {
        when {
            page == "appearance" -> AppearancePage(app, back)
            page == "chats" -> ChatsPage(app, back)
            page == "notifications" -> NotificationsPage(app, back)
            page == "voice" -> VoicePage(app, back)
            page == "projects" -> key(using) { ProjectsPage(app, version, back) }
            page == "memory" -> key(using) {
                MemoryScreen(app, version, back) {
                    app.core.open(it)
                    onBack()
                }
            }
            page == "skills" -> key(using) { SkillsScreen(app, version, back) }
            page == "allowed" -> key(using) { AllowedPage(app, version, back) }
            page == "about" -> AboutPage(app, back)
            else -> {
                val its = computers.find { COMPUTER_PAGE + it.id == page }
                if (its != null) ComputerPage(app, its, back) {
                    back()
                    if (app.core.computers().isEmpty()) onBack()
                } else First(app, version, computers, onBack) { page = it }
            }
        }
    }
}

@Composable
private fun First(app: App, version: Int, computers: List<ComputerInfo>, onBack: () -> Unit, open: (String) -> Unit) {
    val prefs = app.prefs
    val said = settingsSummaries(
        Chosen(
            prefs.theme, prefs.textScale,
            when (prefs.detail) {
                "all" -> Detail.SHOW_ALL
                "summarised" -> Detail.SUMMARISED
                else -> Detail.MINIMAL
            },
            prefs.group, app.core.keepsChats(), prefs.notifyFinished, prefs.voiceFirst, prefs.polish,
        ),
    )
    val projects = remember(version) { app.core.folderProjects().size }
    SettingsPage("Settings", onBack) {
        Group("This phone") {
            Nav("Appearance", { open("appearance") }, said.appearance, R.drawable.palette)
            Nav("Chats", { open("chats") }, said.chats, R.drawable.message_circle)
            Nav("Notifications", { open("notifications") }, said.notifications, R.drawable.bell)
            Nav("Voice", { open("voice") }, said.voice, R.drawable.mic)
        }
        Group("Projects and agents") {
            // Nothing is said of a computer that has not listed them.
            val count = when (projects) {
                0 -> ""
                1 -> "1 project"
                else -> "$projects projects"
            }
            Nav("Projects", { open("projects") }, count, R.drawable.folder)
            Nav("Memory", { open("memory") }, icon = R.drawable.notebook_pen)
            Nav("Skills", { open("skills") }, icon = R.drawable.sparkles)
            Nav("Allowed", { open("allowed") }, icon = R.drawable.shield_check)
        }
        Group("Computers") {
            for (its in computers) {
                val state = if (its.link == Link.Online) "" else its.wrong(its.link.word()) ?: its.link.word()
                Nav(its.name, { open(COMPUTER_PAGE + its.id) }, state, R.drawable.laptop, its.link)
            }
            Setting("Add computer", Modifier.clickable(role = Role.Button) { app.addComputer() }, icon = R.drawable.plus)
        }
        Group("Bunshn") {
            Nav("About and updates", { open("about") }, app.update.line(), R.drawable.info)
        }
    }
}
