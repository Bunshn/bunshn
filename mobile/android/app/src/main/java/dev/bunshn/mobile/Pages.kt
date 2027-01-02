package dev.bunshn.mobile

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.PagerState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.unit.Velocity
import uniffi.bunshn_mobile_core.Chat
import uniffi.bunshn_mobile_core.Link

/** The pages side by side: the list, the open chat, and a tool of it. */
const val LIST = 0
const val CHAT = 1
const val TOOLS = 2

/** This page is the one on the screen: Back is for it. */
val LocalHere = compositionLocalOf { true }

/** At least a part of this page is on the screen. */
val LocalShown = compositionLocalOf { true }

/** `BackHandler` of a screen that is one of the pages. */
@Composable
fun Back(enabled: Boolean = true, onBack: () -> Unit) = BackHandler(enabled && LocalHere.current, onBack)

/** What the tools page shows of a chat. `start` goes up when a tool is to begin anew, at what it is told. */
class Desk(tool: Tool?, turn: String, title: String, file: String?, command: Long, of: String, page: Long, start: Int) {
    /** Null until one was opened: then it is picked for the chat. */
    var tool by mutableStateOf(tool)
        private set

    /** The turn whose changes are shown, "" for all of them, and the file to begin at. */
    var turn = turn
        private set
    var title = title
        private set
    var file = file
        private set

    /** The command, or `ANY`, and its thread if that is not the chat's. */
    var command = command
        private set
    var of = of
        private set

    /** The page of the scratchpad, or `ANY`. */
    var page = page
        private set
    var start by mutableIntStateOf(start)
        private set

    fun changes(turn: String = "", title: String = "Changes", file: String? = null) {
        this.turn = turn
        this.title = title
        this.file = file
        begin(Tool.CHANGES)
    }

    fun commands(command: Long = ANY, of: String = "") {
        this.command = command
        this.of = of
        begin(Tool.TERMINAL)
    }

    fun scratchpad(page: Long = ANY) {
        this.page = page
        begin(Tool.SCRATCHPAD)
    }

    /** As it is opened by its name. */
    fun open(tool: Tool) = when (tool) {
        Tool.CHANGES -> changes()
        Tool.TERMINAL -> commands()
        Tool.SCRATCHPAD -> scratchpad()
        else -> begin(tool)
    }

    private fun begin(its: Tool) {
        tool = its
        start += 1
    }

    companion object {
        val SAVER = listSaver<Desk, Any?>(
            { listOf(it.tool?.name, it.turn, it.title, it.file, it.command, it.of, it.page, it.start) },
            {
                Desk(
                    (it[0] as String?)?.let(Tool::valueOf), it[1] as String, it[2] as String, it[3] as String?, it[4] as Long,
                    it[5] as String, it[6] as Long, it[7] as Int,
                )
            },
        )
    }
}

/** How many pages there are: a chat that is still to be made has no tools. */
fun pages(chat: Chat?) = when {
    chat == null -> 1
    chat.threadId.isEmpty() -> 2
    else -> 3
}

/** The list, the chat and its tools, to swipe between. All stay as they are while another one is on the
 * screen, so that what goes on there does, such as a recording or a commit. */
@Composable
fun Pages(app: App, pager: PagerState, chat: Chat?, link: Link, version: Int, list: @Composable (version: Int) -> Unit) {
    val desk = rememberSaveable(chat?.key, saver = Desk.SAVER) { Desk(null, "", "Changes", null, ANY, "", ANY, 0) }
    // A chat that was opened comes on the screen, from wherever that was. A new one that its first message
    // has made is the same to the user.
    var last by rememberSaveable { mutableStateOf<String?>(null) }
    var made by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(chat?.key) {
        val same = chat == null || chat.key == last || made && chat.threadId.isNotEmpty()
        last = chat?.key
        made = chat != null && chat.threadId.isEmpty()
        if (!same) app.turnTo(CHAT)
    }
    val turn = app.turn
    LaunchedEffect(turn) {
        if (turn == null) return@LaunchedEffect
        try {
            if (turn.page < pages(chat)) pager.animateScrollToPage(turn.page)
        } finally {
            // Also when a finger on the screen stopped it.
            app.turned(turn)
        }
    }
    val focus = LocalFocusManager.current
    var was by remember { mutableIntStateOf(pager.currentPage) }
    LaunchedEffect(pager.currentPage) {
        // With the keyboard. A field that keeps the focus would pull its page back.
        if (pager.currentPage != was) focus.clearFocus()
        was = pager.currentPage
    }
    HorizontalPager(pager, Modifier.fillMaxSize(), beyondViewportPageCount = 2, key = { it }) { page ->
        val shown by remember(page) {
            derivedStateOf { kotlin.math.abs(page - pager.currentPage - pager.currentPageOffsetFraction) < 1f }
        }
        // What is out of sight is not drawn anew for each word of a reply.
        val seen = remember { intArrayOf(version) }
        if (shown) seen[0] = version
        CompositionLocalProvider(LocalHere provides (pager.currentPage == page), LocalShown provides shown) {
            when {
                page == LIST -> list(seen[0])
                chat == null -> {}
                // It reads aloud and says what is sent also from the other pages.
                page == CHAT -> ChatScreen(app, chat, link, version, desk)
                else -> {
                    var been by rememberSaveable(chat.key) { mutableStateOf(false) }
                    if (shown && !been) been = true
                    if (been) ToolsPage(app, chat, link, seen[0], desk)
                }
            }
        }
    }
}

/** Scrolls sideways on a page that is swiped sideways. What began as a scroll in here stays one: the page
 * only moves with a swipe that finds nothing more to scroll. */
fun Modifier.sideways(given: ScrollState? = null) = composed {
    val state = given ?: rememberScrollState()
    val keep = remember(state) {
        object : NestedScrollConnection {
            private var scrolled = false

            override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
                if (consumed.x != 0f) scrolled = true
                return if (scrolled) Offset(available.x, 0f) else Offset.Zero
            }

            override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
                val its = scrolled
                scrolled = false
                return if (its) Velocity(available.x, 0f) else Velocity.Zero
            }
        }
    }
    nestedScroll(keep).horizontalScroll(state)
}
