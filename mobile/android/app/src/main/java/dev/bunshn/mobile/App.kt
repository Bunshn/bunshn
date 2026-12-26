package dev.bunshn.mobile

import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.setValue
import java.io.File
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import uniffi.bunshn_mobile_core.Core
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Listener

/** Holds the Rust core for the life of the process, and turns its calls into state and notifications. */
class App : Application(), Listener {
    lateinit var core: Core
    lateinit var prefs: Prefs
    lateinit var update: AppUpdate

    /** Replies being read aloud. */
    var speaking = 0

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

    val dictation = Dictation(this)

    /** A pairing link that another app opened: used once the user says so. */
    var offered by mutableStateOf<String?>(null)

    /** Show the pairing screen though the phone is paired. */
    var pairing by mutableStateOf(false)

    /** A pairing was begun and has not ended. */
    var sent by mutableStateOf(false)

    fun typing(card: String, something: Boolean) {
        if (something) answering += card else answering -= card
    }

    /** Another computer must not get what is being dictated: no switch or unpair until it is written. */
    fun busy(): Boolean {
        val busy = dictation.listening || dictation.writing
        if (busy) Toast.makeText(this, "Finish dictating first", Toast.LENGTH_SHORT).show()
        return busy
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

    /** Open the thread of a notification, on its computer. */
    fun openThread(computer: String?, thread: String) {
        if (computer != null) {
            val its = core.computers().find { it.id == computer } ?: return
            if (!its.current && busy()) return
            core.switchTo(computer)
            pairing = false
            sent = false
        }
        if (!held()) core.open(thread)
    }

    /** While the mic is on, the open thread must stay: the words go there. */
    fun held(): Boolean {
        if (dictation.listening) Toast.makeText(this, "Finish dictating to change thread", Toast.LENGTH_SHORT).show()
        return dictation.listening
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
        prefs = Prefs(this)
        // The pairing opens the user's computer: Android must not copy it to their next phone.
        val old = File(filesDir, "pairing.json")
        if (old.exists()) old.renameTo(File(noBackupFilesDir, old.name))
        core = Core(noBackupFilesDir.path, this)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(
            object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) = core.network(true)
                override fun onLost(network: Network) = core.network(false)
            },
        )
        update = AppUpdate(this)
        keepLink()
    }

    /** Run the service that keeps the connection while the app is closed, when paired. */
    fun keepLink() {
        val service = Intent(this, LinkService::class.java)
        if (core.link() == Link.Unpaired) stopService(service) else startForegroundService(service)
    }

    fun openApp(computer: String? = null, thread: String? = null): PendingIntent {
        val intent = Intent(this, MainActivity::class.java).putExtra(COMPUTER, computer).putExtra(THREAD, thread)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return PendingIntent.getActivity(this, listOf(computer, thread).hashCode(), intent, flags)
    }

    override fun changed() {
        version.value += 1
        // An install may have waited for what has just ended. Called from the core's threads.
        if (!visible) Handler(Looper.getMainLooper()).post { if (::update.isInitialized) update.later() }
    }

    override fun attention(computer: String, threadId: String, title: String, needsYou: Boolean) {
        if (visible && core.onScreen(threadId)) return
        if (!needsYou && !prefs.notifyFinished) return
        val notes = getSystemService(NotificationManager::class.java)
        val tag = "$computer/$threadId"
        val kind = if (needsYou) NEEDS_YOU else FINISHED
        val note = Notification.Builder(this, ATTENTION)
            .setSmallIcon(R.drawable.mark)
            .setContentTitle(title)
            .setContentText(if (needsYou) "Needs you" else "Finished")
            .setContentIntent(openApp(computer, threadId))
            .setAutoCancel(true)
            .build()
        // One notification per thread: a newer state replaces the older.
        notes.cancel(tag, if (needsYou) FINISHED else NEEDS_YOU)
        notes.notify(tag, kind, note)
    }

    /** Withdraws "Needs you" for what was answered elsewhere. */
    override fun waiting(computer: String, threadIds: List<String>) {
        val notes = getSystemService(NotificationManager::class.java)
        for (shown in notes.activeNotifications) {
            val tag = shown.tag ?: continue
            val (of, thread) = tag.substringBefore('/') to tag.substringAfter('/')
            if (shown.id == NEEDS_YOU && of == computer && thread !in threadIds) notes.cancel(tag, NEEDS_YOU)
        }
    }

    companion object {
        const val ATTENTION = "attention"
        const val LINK = "link"
        const val THREAD = "thread"
        const val COMPUTER = "computer"
        private const val NEEDS_YOU = 2
        private const val FINISHED = 3
    }
}
