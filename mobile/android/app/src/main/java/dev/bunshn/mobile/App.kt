package dev.bunshn.mobile

import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import kotlinx.coroutines.flow.MutableStateFlow
import uniffi.bunshn_mobile_core.Core
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.Listener

/** Holds the Rust core for the life of the process, and turns its calls into state and notifications. */
class App : Application(), Listener {
    lateinit var core: Core
    lateinit var prefs: Prefs

    /** Goes up whenever the core has something new to show. */
    val version = MutableStateFlow(0)

    /** The activity is on screen. */
    var visible = false

    val dictation = Dictation(this)

    /** A pairing link that another app opened: used once the user says so. */
    var offered by mutableStateOf<String?>(null)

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
        keepLink()
    }

    /** Run the service that keeps the connection while the app is closed, when paired. */
    fun keepLink() {
        val service = Intent(this, LinkService::class.java)
        if (core.link() == Link.Unpaired) stopService(service) else startForegroundService(service)
    }

    fun openApp(thread: String? = null): PendingIntent {
        val intent = Intent(this, MainActivity::class.java).putExtra(THREAD, thread)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return PendingIntent.getActivity(this, thread.hashCode(), intent, flags)
    }

    override fun changed() {
        version.value += 1
    }

    override fun attention(threadId: String, title: String, needsYou: Boolean) {
        if (visible && core.onScreen(threadId)) return
        if (!needsYou && !prefs.notifyFinished) return
        val note = Notification.Builder(this, ATTENTION)
            .setSmallIcon(R.drawable.mark)
            .setContentTitle(title)
            .setContentText(if (needsYou) "Needs you" else "Finished")
            .setContentIntent(openApp(threadId))
            .setAutoCancel(true)
            .build()
        // One notification per thread: a newer state replaces the older.
        getSystemService(NotificationManager::class.java).notify(threadId.hashCode(), note)
    }

    companion object {
        const val ATTENTION = "attention"
        const val LINK = "link"
        const val THREAD = "thread"
    }
}
