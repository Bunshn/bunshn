package dev.bunshn.mobile

import android.app.Application
import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.res.Configuration
import android.media.AudioManager
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.os.VibrationEffect
import android.os.Vibrator
import android.widget.Toast
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.setValue
import java.io.File
import java.util.TimeZone
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Alert
import uniffi.bunshn_mobile_core.AlertAsk
import uniffi.bunshn_mobile_core.Core
import uniffi.bunshn_mobile_core.CoreException
import uniffi.bunshn_mobile_core.Detail
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Listener
import uniffi.bunshn_mobile_core.Picked
import uniffi.bunshn_mobile_core.Place
import uniffi.bunshn_mobile_core.Reach
import uniffi.bunshn_mobile_core.Voice

/** Holds the Rust core for the life of the process, and turns its calls into state and notifications. */
class App : Application(), Listener {
    lateinit var core: Core
    lateinit var prefs: Prefs
    lateinit var update: AppUpdate
    lateinit var news: News
    lateinit var live: Live
    lateinit var widgets: Widgets

    /** Replies being read aloud. */
    var speaking = 0

    /** The question before the computer downloads its voice is up, or how that goes on. */
    var voiceAsk by mutableStateOf(false)

    /** Goes up when a message that waited is put back into its box. */
    var takenBack by mutableIntStateOf(0)

    /** Reads the replies of the open chat. */
    val reader = Reader(this)

    /** The open chat reads its replies aloud. */
    var aloud by mutableStateOf(false)

    /** The switch that the question about the voice is for. */
    var voiceFor: (Boolean) -> Unit = {}
        private set

    /** There is no voice: ask, for a chat that is to read aloud already. */
    fun askVoice() {
        voiceFor = { if (!it) core.readAloud(false) }
        voiceAsk = true
    }

    /** `set` the switch of a chat, or the one of the settings, which new chats start with. Without a voice on
     * the computer the user is asked first. */
    fun readAloud(on: Boolean, set: (Boolean) -> Unit, failed: (String) -> Unit) {
        set(false)
        if (on) scope.launch {
            try {
                if (core.voice() is Voice.Missing) {
                    voiceFor = set
                    voiceAsk = true
                } else set(true)
            } catch (e: CoreException) {
                failed(why(e))
            }
        }
    }


    /** Cards with an answer typed or picked and not sent. */
    val answering = mutableSetOf<String>()

    /** Dialogs and fields with something begun in them (`Holds`). */
    var holds = 0

    /** Goes up whenever the core has something new to show. */
    val version = MutableStateFlow(0)

    /**
     * `version` for a screen, at most ten times a second: a reply streams in faster than it is
     * worth drawing. The last change always arrives.
     */
    @Composable
    fun changes(): Int = produceState(version.value) {
        version.collect {
            value = it
            delay(100)
        }
    }.value

    /** The activity is on screen. */
    var visible = false
        set(on) {
            field = on
            core.reading(on && chatUp)
        }

    /** The page to turn to (`Pages`), null once it is there. */
    var turn by mutableStateOf<Turn?>(null)
        private set

    class Turn(val page: Int)

    fun turnTo(page: Int) {
        turn = Turn(page)
    }

    fun turned(its: Turn) {
        if (turn === its) turn = null
    }

    /** Open a thread, and turn to its chat also if it was open already. Not while the mic is on. */
    fun open(thread: String) {
        if (held()) return
        core.open(thread)
        turnTo(CHAT)
    }

    fun openHelper(under: String, id: String) {
        if (held()) return
        core.openHelper(under, id)
        turnTo(CHAT)
    }

    /** The screen of the open chat is up. */
    var chatUp = false
        set(on) {
            field = on
            core.reading(on && visible)
        }

    val dictation = Dictation(this)
    val quick = QuickDictation(this)

    private val scope = MainScope()

    /** Picked files that are being copied, for the chat with this key. */
    val copying = mutableStateMapOf<Job, String>()

    /** What another app shared, until the user picks a thread for it. */
    var shared by mutableStateOf<Shared?>(null)

    /** Attach what `files` gives to the message box of `chat`. */
    fun attach(chat: Here, files: suspend () -> List<Picked>) {
        val job = scope.launch(start = CoroutineStart.LAZY) {
            holds++
            try {
                val picked = files()
                withContext(Dispatchers.IO) { core.attach(chat.computer, chat.key, picked) }
            } finally {
                holds--
                update.later()
            }
        }
        copying[job] = chat.key
        job.invokeOnCompletion { scope.launch { copying -= job } }
        job.start()
    }

    /** Take what another app shares, and ask where it goes. */
    fun offer(intent: Intent) {
        if (core.link() == Link.Unpaired) {
            return Toast.makeText(this, "Pair with your computer first", Toast.LENGTH_LONG).show()
        }
        val uris = sharedFiles(this, intent)
        val text = runCatching { intent.getStringExtra(Intent.EXTRA_TEXT) }.getOrNull().orEmpty().take(100_000)
        if (uris.isEmpty() && text.isBlank()) {
            return Toast.makeText(this, "Nothing in there can be attached", Toast.LENGTH_LONG).show()
        }
        drop()
        // At once: the other app lets go of them soon.
        shared = Shared(uris.size, text, scope.async(Dispatchers.IO) { copyIn(this@App, uris) })
        pairing = false
        // To the list. The mic is off: it does not outlast a look at another app.
        while (core.chat(Detail.MINIMAL) != null) core.leave()
        changed()
    }

    /** The user tapped a thread of the list: what was shared goes into its message box. */
    fun placeShared() {
        val its = shared ?: return
        val chat = here() ?: return
        shared = null
        scope.launch {
            val files = its.files.await()
            withContext(Dispatchers.IO) { core.share(chat.computer, chat.key, files, its.text) }
        }
    }

    /** Forget what was shared. */
    fun drop() {
        val its = shared ?: return
        shared = null
        scope.launch { its.files.await().forEach { File(it.path).delete() } }
    }

    /** What the user calls the computer in use. */
    fun computerName() = core.computers().find { it.current }?.name ?: "Your computer"

    /** The open chat. */
    fun here(): Here? {
        val computer = core.computers().find { it.current }?.id ?: return null
        return core.chat(Detail.MINIMAL)?.let { Here(computer, it.key) }
    }

    /** A pairing link that another app opened: used once the user says so. */
    var offered by mutableStateOf<String?>(null)

    /** Show the pairing screen though the phone is paired. */
    var pairing by mutableStateOf(false)

    /** A pairing was begun and has not ended. */
    var sent by mutableStateOf(false)

    fun typing(card: String, something: Boolean) {
        if (something) answering += card else answering -= card
    }

    /** A note of the memory is open with changes that are not saved. */
    var noting = false

    /** Words for the agent wait in the scratchpad, for a thread of this computer. */
    var padding = false

    /** The numbers of such words that went into the message box as the scratchpad was left: it must not have
     * them again. */
    val given = mutableSetOf<String>()

    /** Another computer must not get what is being dictated or noted: no switch or unpair until it is
     * written. */
    fun busy(): Boolean {
        val why = when {
            dictation.listening || dictation.writing -> "Finish dictating first"
            noting -> "Save or leave your note first"
            padding -> "Send or clear what you wrote for the scratchpad first"
            else -> return false
        }
        Toast.makeText(this, why, Toast.LENGTH_SHORT).show()
        return true
    }

    fun addComputer() {
        if (busy()) return
        core.clearPairError()
        pairing = true
    }

    fun pair(text: String) {
        pairing = true
        sent = core.pair(text)
    }

    fun switchTo(computer: String) {
        if (core.computers().any { it.id == computer && !it.current } && busy()) return
        core.switchTo(computer)
    }

    /** Open the thread of a notification, on its computer; without one, that computer. What it asks
     * (`ask`, "" if that is not known) opens in the thread at the top. */
    fun openThread(computer: String?, thread: String?, ask: String?) {
        if (computer != null) {
            // Android takes the notification away too, but later, and its place is free now.
            if (thread != null) synchronized(this) {
                val its = up().filter { "${it.tag}/".startsWith("$computer/$thread/") }
                for (note in its) cancel(note.id, note.tag)
                waiting(computer)
            }
            val its = core.computers().find { it.id == computer } ?: return
            if (!its.current && busy()) return
            core.switchTo(computer)
            pairing = false
            sent = false
        }
        if (thread == null || held()) return
        if (ask != null) core.openAsk(thread, ask) else core.open(thread)
        turnTo(CHAT)
    }

    /** Open what a search found, on its computer. */
    fun openHit(computer: String, thread: String, message: Long?) {
        if (busy()) return
        core.switchTo(computer)
        core.openHit(thread, message)
        turnTo(CHAT)
    }

    /** While the mic is on, the open thread must stay: the words go there. */
    fun held(): Boolean {
        if (dictation.listening) Toast.makeText(this, "Finish dictating to change thread", Toast.LENGTH_SHORT).show()
        return dictation.listening
    }

    /** What is said now goes to a field on its screen, which must stay. */
    fun tied(): Boolean {
        if (dictation.tied) Toast.makeText(this, "Finish dictating first", Toast.LENGTH_SHORT).show()
        return dictation.tied
    }

    override fun onCreate() {
        super.onCreate()
        // The process of a page (Page.kt) gets nothing of the app.
        if (Build.VERSION.SDK_INT >= 30 && getProcessName() != packageName) return
        val notes = getSystemService(NotificationManager::class.java)
        notes.createNotificationChannel(
            NotificationChannel(ATTENTION, "Agents", NotificationManager.IMPORTANCE_HIGH)
        )
        notes.createNotificationChannel(
            NotificationChannel(LINK, "Connection", NotificationManager.IMPORTANCE_MIN)
        )
        // Android makes no Live Update of what is on the one above.
        notes.createNotificationChannel(
            NotificationChannel(WORK, "Live progress", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) }
        )
        prefs = Prefs(this)
        // The pairing opens the user's computer: Android must not copy it to their next phone.
        val old = File(filesDir, "pairing.json")
        if (old.exists()) old.renameTo(File(noBackupFilesDir, old.name))
        core = Core(noBackupFilesDir.path, this)
        core.readsAs(prefs.shows(), prefs.readAloud)
        live = Live(this)
        widgets = Widgets(this)
        onConfigurationChanged(resources.configuration)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(
            object : ConnectivityManager.NetworkCallback() {
                // Behind a VPN the default network stays when the phone changes networks: only this tells.
                private var carried: List<Boolean>? = null

                override fun onAvailable(network: Network) {
                    carried = null
                    core.network(true)
                }

                override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                    val now = listOf(NetworkCapabilities.TRANSPORT_WIFI, NetworkCapabilities.TRANSPORT_CELLULAR)
                        .map(caps::hasTransport) + caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
                    // Signal strength comes this way too, all the time.
                    if (carried != null && carried != now) core.network(true)
                    carried = now
                }

                override fun onLost(network: Network) = core.network(false)
            },
        )
        update = AppUpdate(this)
        news = News(this)
        news.start()
        // Copies that an ended app left behind; a photo may still be being taken.
        scope.launch(Dispatchers.IO) {
            val old = System.currentTimeMillis() - 24 * 3600_000L
            for (dir in listOf(PICKED, CAMERA)) File(cacheDir, dir).listFiles()?.forEach { if (it.lastModified() < old) it.delete() }
        }
        keepLink()
    }

    /** Run the service that keeps the connection while the app is closed, when paired. */
    fun keepLink() {
        val service = Intent(this, LinkService::class.java)
        if (core.link() == Link.Unpaired) stopService(service)
        // Android refuses it to a process that was only started to draw a widget: the app starts it.
        else runCatching { startForegroundService(service) }
    }

    fun openApp(computer: String? = null, thread: String? = null, ask: String? = null): PendingIntent {
        val intent = Intent(this, MainActivity::class.java)
            .putExtra(COMPUTER, computer).putExtra(THREAD, thread).putExtra(ASK, ask)
        // Tells the notifications apart: none must open the thread of another.
        if (computer != null) intent.setData(Uri.fromParts(OPEN, "$computer/${thread ?: ""}/${ask ?: ""}", null))
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return PendingIntent.getActivity(this, 0, intent, flags)
    }

    override fun changed() {
        version.value += 1
        // An install may have waited for what has just ended. Called from the core's threads.
        if (!visible) Handler(Looper.getMainLooper()).post { if (::update.isInitialized) update.later() }
    }

    override fun offset(at: Long) = TimeZone.getDefault().getOffset(at) / 60_000

    override fun unmetered() = !getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered

    override fun glance() {
        // The core may already say so while it is made.
        Handler(Looper.getMainLooper()).post {
            live.changed()
            widgets.changed()
        }
    }

    @Synchronized
    override fun attention(alert: Alert) {
        if (visible) when (core.reach(alert.threadId)) {
            Reach.HERE -> return
            Reach.STRIP -> return heard(alert)
            Reach.NOTIFY -> {}
        }
        if (!alert.needsYou && !prefs.notifyFinished) return
        val ended = "${alert.computer}/${alert.threadId}"
        // What asks something has a notification for each ask: it never turns into another one under
        // the user's finger, and the next one makes itself heard.
        val (id, tag) = if (alert.needsYou) NEEDS_YOU to "${alert.computer}/${alert.key}" else FINISHED to ended
        if (alert.needsYou) cancel(FINISHED, ended)
        val its = up().filter { it.tag.startsWith("${alert.computer}/") }
        if (its.none { it.id == id && it.tag == tag }) {
            val (asking, over) = its.partition { it.id == NEEDS_YOU }
            when (core.place(alert.computer, alert.key, asking.size.toUInt(), over.size.toUInt(), alert.needsYou)) {
                Place.BESIDE -> {}
                Place.INSTEAD -> over.minBy { it.at }.let { cancel(it.id, it.tag) }
                Place.MORE -> {
                    val more = note(alert.computer, null, alert.computerName.ifEmpty { "Bunshn" })
                    return post(MORE, alert.computer, more.setContentText("More threads need you: open the app"))
                }
                Place.NOWHERE -> return
            }
        }
        val ask = alert.ask
        val asks = if (alert.needsYou) ask?.id ?: "" else null
        val note = note(alert.computer, alert.threadId, alert.title, asks)
            .setContentText(ask?.folded ?: if (alert.needsYou) "Needs you: open the app" else "Finished")
            .setSubText(listOf(alert.path, alert.computerName).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { null })
            .setOnlyAlertOnce(true)
            // Not on a watch, which may not be locked.
            .setLocalOnly(alert.needsYou)
        if (ask != null) {
            note.setStyle(Notification.BigTextStyle().bigText(ask.text))
            if (ask.allow) note.addAction(answer(alert, ask, true))
            if (ask.deny) note.addAction(answer(alert, ask, false))
        }
        post(id, tag, note)
    }

    /** What was heard of while the open chat had it in its strip. */
    private val heard = mutableSetOf<String>()

    /** The strip says it already. Who only has the phone beside them hears it, as loud as the user lets
     * a notification be. */
    private fun heard(alert: Alert) {
        if (!alert.needsYou || !heard.add("${alert.computer}/${alert.key}")) return
        if (heard.size > 500) heard.clear()
        val notes = getSystemService(NotificationManager::class.java)
        val its = notes.getNotificationChannel(ATTENTION)
        val quiet = notes.currentInterruptionFilter != NotificationManager.INTERRUPTION_FILTER_ALL
        if (quiet || !notes.areNotificationsEnabled() || its.importance < NotificationManager.IMPORTANCE_DEFAULT) return
        val ringer = getSystemService(AudioManager::class.java).ringerMode
        // Not into what is being dictated.
        if (ringer == AudioManager.RINGER_MODE_NORMAL && !dictation.listening) its.sound?.let { sound ->
            RingtoneManager.getRingtone(this, sound)?.apply { audioAttributes = its.audioAttributes }?.play()
        }
        if (ringer != AudioManager.RINGER_MODE_SILENT) {
            getSystemService(Vibrator::class.java).vibrate(VibrationEffect.createOneShot(200, VibrationEffect.DEFAULT_AMPLITUDE))
        }
    }

    private data class Up(val id: Int, val tag: String, val at: Long)

    /** What was put up (true) or taken away in the last seconds: Android lists that a little later. */
    private val fresh = mutableMapOf<Pair<Int, String>, Pair<Boolean, Long>>()

    /** When a notification last came or went, which may have moved the others under the finger. */
    @Volatile
    private var moved = -MOVED

    /** The notifications about threads that are up. */
    private fun up(): List<Up> {
        val now = System.currentTimeMillis()
        fresh.values.removeAll { now - it.second > 5000 }
        val shown = getSystemService(NotificationManager::class.java).activeNotifications
            .filter { it.tag != null && (it.id == NEEDS_YOU || it.id == FINISHED) }
            .map { Up(it.id, it.tag, it.postTime) }
        val new = fresh.filterValues { it.first }.map { (its, of) -> Up(its.first, its.second, of.second) }
        return shown.filter { (it.id to it.tag) !in fresh } + new
    }

    private fun post(id: Int, tag: String, note: Notification.Builder) {
        if (id == NEEDS_YOU) note.setDeleteIntent(swiped(tag))
        if (id != MORE) fresh[id to tag] = true to System.currentTimeMillis()
        moved = SystemClock.elapsedRealtime()
        getSystemService(NotificationManager::class.java).notify(tag, id, note.build())
    }

    private fun cancel(id: Int, tag: String) {
        val shown = getSystemService(NotificationManager::class.java).activeNotifications
        val more = id == MORE && shown.any { it.id == id && it.tag == tag }
        if (up().any { it.id == id && it.tag == tag } || more) moved = SystemClock.elapsedRealtime()
        if (id != MORE) fresh[id to tag] = false to System.currentTimeMillis()
        getSystemService(NotificationManager::class.java).cancel(tag, id)
    }

    /** Tell the core how much text a notification has room for. */
    private fun measure(now: Configuration): String {
        // Bold text is a little wider.
        val bold = Build.VERSION.SDK_INT >= 31 && now.fontWeightAdjustment in 1..1000
        val width = now.smallestScreenWidthDp.toFloat()
        val scale = now.fontScale * if (bold) 1.1f else 1f
        core.notesHave(width, scale)
        return "$width $scale"
    }

    /** What was measured for the text and screen of before may be cut now: answer it in the app. */
    @Synchronized
    override fun onConfigurationChanged(now: Configuration) {
        super.onConfigurationChanged(now)
        if (!::core.isInitialized) return
        // It may be dark now, or have larger text.
        widgets.redraw()
        val size = measure(now)
        if (size == prefs.noteSize) return
        prefs.noteSize = size
        val notes = getSystemService(NotificationManager::class.java)
        for (shown in notes.activeNotifications) {
            if (shown.id != NEEDS_YOU || shown.notification.actions == null) continue
            val note = Notification.Builder.recoverBuilder(this, shown.notification)
            notes.notify(shown.tag, NEEDS_YOU, note.setActions().setContentText("Needs you: open the app").build())
        }
    }

    private fun note(computer: String, thread: String?, title: String, ask: String? = null) = Notification.Builder(this, ATTENTION)
        .setSmallIcon(R.drawable.mark)
        .setContentTitle(title)
        .setContentIntent(openApp(computer, thread, ask))
        .setAutoCancel(true)

    private fun answer(alert: Alert, ask: AlertAsk, allow: Boolean): Notification.Action {
        val intent = Intent(this, AnswerAlert::class.java)
            // Tells the answers apart: one must never go out for another.
            .setData(Uri.fromParts("answer", "${alert.computer}/${alert.key}/$allow", null))
            .putExtra(COMPUTER, alert.computer).putExtra(THREAD, alert.threadId).putExtra(KEY, alert.key)
            .putExtra(TITLE, alert.title).putExtra(ASK, ask.id).putExtra(ALLOW, allow)
            .putExtra(AT, SystemClock.elapsedRealtime())
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val act = PendingIntent.getBroadcast(this, 0, intent, flags)
        val action = Notification.Action.Builder(null, if (allow) "Allow" else "Deny", act)
        // From Android 12 on, a locked phone asks to be unlocked and then answers. Before, it sends
        // the answer at once, and `answerAlert` refuses it.
        if (Build.VERSION.SDK_INT >= 31) action.setAuthenticationRequired(true)
        return action.build()
    }

    /** What was dictated from the home screen was not sent, and why. */
    fun notSent(why: String) {
        val note = Notification.Builder(this, ATTENTION).setSmallIcon(R.drawable.mark).setContentTitle("Not sent")
            .setContentText(why).setStyle(Notification.BigTextStyle().bigText(why))
            .setContentIntent(openApp()).setAutoCancel(true)
        getSystemService(NotificationManager::class.java).notify(NOT_SENT, note.build())
    }

    /** Says that the user has swiped a notification away. */
    private fun swiped(tag: String): PendingIntent {
        val intent = Intent(this, AnswerAlert::class.java).setData(Uri.fromParts("swiped", tag, null))
            .putExtra(COMPUTER, tag.substringBefore('/')).putExtra(SWIPED, tag)
        return PendingIntent.getBroadcast(this, 0, intent, PendingIntent.FLAG_IMMUTABLE)
    }

    /** Answer what a notification asks. It is gone at once, and back if that did not work. */
    suspend fun answerAlert(intent: Intent) {
        val tapped = SystemClock.elapsedRealtime()
        val computer = intent.getStringExtra(COMPUTER) ?: return
        intent.getStringExtra(SWIPED)?.let { tag ->
            // There is room for one that had none.
            return synchronized(this) {
                fresh[NEEDS_YOU to tag] = false to System.currentTimeMillis()
                waiting(computer)
            }
        }
        // It came up under the finger, or was moved there: nobody has read it.
        val unread = tapped - maxOf(moved, intent.getLongExtra(AT, 0)) < MOVED
        val key = intent.getStringExtra(KEY) ?: return
        val ask = intent.getStringExtra(ASK) ?: return
        // Whoever finds the phone locked cannot answer. Where Android has it unlocked first, it says so
        // a moment after it has let the answer through.
        val guard = getSystemService(KeyguardManager::class.java)
        var waits = if (Build.VERSION.SDK_INT >= 31) 10 else 0
        while (guard.isDeviceLocked && waits-- > 0) delay(100)
        if (guard.isDeviceLocked) {
            Toast.makeText(this, "Unlock the phone to answer", Toast.LENGTH_SHORT).show()
            return
        }
        if (unread) {
            Toast.makeText(this, "Not sent, as this had just moved: tap again", Toast.LENGTH_SHORT).show()
            return
        }
        val tag = "$computer/$key"
        synchronized(this) { cancel(NEEDS_YOU, tag) }
        // No update in the middle of it.
        holds++
        try {
            core.answerAlert(computer, ask, intent.getBooleanExtra(ALLOW, false))
        } catch (e: CoreException) {
            synchronized(this) {
                // Answered elsewhere, or by this after all: there is nothing left to say.
                if (core.outdated(computer, listOf(key)).isEmpty()) {
                    val note = note(computer, intent.getStringExtra(THREAD), intent.getStringExtra(TITLE) ?: "", ask)
                    post(NEEDS_YOU, tag, note.setLocalOnly(true).setContentText(why(e)).setStyle(Notification.BigTextStyle().bigText(why(e))))
                }
            }
        } finally {
            holds--
            update.later()
        }
    }

    /** Withdraws what no longer asks anything, and shows what there is room for now. */
    @Synchronized
    override fun waiting(computer: String) {
        val asking = up().filter { it.id == NEEDS_YOU }.map { it.tag }
        val its = asking.filter { it.startsWith("$computer/") }.map { it.removePrefix("$computer/") }
        val review = core.review(computer, its)
        for (key in review.gone) cancel(NEEDS_YOU, "$computer/$key")
        if (!review.more) cancel(MORE, computer)
        review.alerts.forEach(::attention)
    }

    companion object {
        const val ATTENTION = "attention"
        const val LINK = "link"
        const val WORK = "work"
        const val THREAD = "thread"
        const val COMPUTER = "computer"
        const val ASK = "ask"

        /** The mic is needed, and only an open app can ask for it. */
        const val MIC = "mic"

        /** The scheme of what a notification opens. */
        const val OPEN = "open"
        private const val SWIPED = "swiped"

        /** Milliseconds in which nobody reads what has come up or moved. */
        private const val MOVED = 1000L
        private const val TITLE = "title"
        private const val KEY = "key"
        private const val AT = "at"
        private const val ALLOW = "allow"
        private const val NEEDS_YOU = 2
        private const val FINISHED = 3
        private const val MORE = 4
        private const val NOT_SENT = 5
    }
}
