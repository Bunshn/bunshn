package dev.bunshn.mobile

import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.text.format.DateFormat
import java.util.Date
import uniffi.bunshn_mobile_core.Glance
import uniffi.bunshn_mobile_core.Progress

/**
 * The lasting notification: what the agents do that the user wrote to from this phone, or that Bunshn
 * watches. It has no buttons, and names no work while the phone is locked.
 */
class Live(private val app: App) {
    private val main = Handler(Looper.getMainLooper())
    private val notes = app.getSystemService(NotificationManager::class.java)

    /** `LinkService` runs: without it nothing holds the notification up. */
    var on = false

    /** What it was last about, and since when it says so. */
    private var about: String? = null
    private var hid = false
    private var at = -PAUSE

    init {
        // Android may show a private notification whole on the lock screen, if the user lets it do so
        // for messages: so this one is another while the phone is locked.
        val turns = IntentFilter(Intent.ACTION_SCREEN_OFF)
        turns.addAction(Intent.ACTION_SCREEN_ON)
        turns.addAction(Intent.ACTION_USER_PRESENT)
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) = show()
        }
        app.registerReceiver(receiver, turns)
    }

    /** Something has changed. Called from the core's threads. */
    fun changed() {
        main.post(::show)
    }

    /** What the service starts with. */
    fun note(): Notification {
        val glance = app.core.glance()
        about = key(glance)
        hid = hidden()
        at = SystemClock.elapsedRealtime()
        return build(glance, hid)
    }

    private fun show() {
        main.removeCallbacksAndMessages(null)
        if (!on) return
        val glance = app.core.glance()
        val new = key(glance) != about
        val wait = at + PAUSE - SystemClock.elapsedRealtime()
        if (!new && hidden() == hid) {
            // Nothing of it is shown otherwise.
            if (glance.lead == null) return
            if (wait > 0) return main.postDelayed(::show, wait).let {}
        }
        // The user swiped it away: it is back with the next work, not with the next task.
        val up = notes.activeNotifications.any { it.id == ID && it.tag == null }
        if (!up && (!new || glance.lead == null)) return
        notes.notify(ID, note())
    }

    private fun key(glance: Glance) = glance.lead?.let { "${it.computer}/${it.threadId}/${it.of > 0u}" }

    /** The screen is off or locked. */
    private fun hidden() = !app.getSystemService(PowerManager::class.java).isInteractive ||
        app.getSystemService(KeyguardManager::class.java).isKeyguardLocked

    private fun build(glance: Glance, hidden: Boolean): Notification {
        val lead = glance.lead ?: return Notification.Builder(app, App.LINK)
            .setSmallIcon(R.drawable.mark)
            .setContentTitle("Watching your agents")
            .setContentIntent(app.openApp())
            .setOngoing(true)
            .build()
        val numbers = numbers(glance, lead)
        return if (hidden) numbers.build() else whole(glance, lead).setPublicVersion(numbers.build()).build()
    }

    private fun base(lead: Progress) = Notification.Builder(app, App.WORK)
        .setSmallIcon(R.drawable.mark)
        .setContentIntent(app.openApp(lead.computer, lead.threadId))
        .setColor(accent())
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .setLocalOnly(true)
        .setCategory(Notification.CATEGORY_PROGRESS)
        // Android would fold it into one with those about threads.
        .setGroup(App.WORK)
        .setWhen(lead.since)
        .setShowWhen(true)

    /** For a locked phone. */
    private fun numbers(glance: Glance, lead: Progress): Notification.Builder {
        val works = if (glance.working == 1u) "1 agent is working" else "${glance.working} agents are working"
        val waits = if (glance.needsYou == 1u) "1 needs you" else "${glance.needsYou} need you"
        val texts = listOfNotNull(waits.takeIf { glance.needsYou > 0u }, lead.heard?.let(::heard))
        return base(lead).setVisibility(Notification.VISIBILITY_PUBLIC)
            .setContentTitle(works)
            .setContentText(texts.joinToString(" · ").ifEmpty { null })
    }

    private fun whole(glance: Glance, lead: Progress): Notification.Builder {
        val others = glance.working - 1u
        val more = when (others) {
            0u -> ""
            1u -> "1 more works"
            else -> "$others more work"
        }
        val (at, of) = lead.at.toInt() to lead.of.toInt()
        val step = if (of > 0) "$at of $of" else ""
        // Beside the title there is no room for it in large text.
        val large = app.resources.configuration.fontScale > 1.15f
        val does = lead.heard?.let(::heard) ?: listOf(if (of > 0) "Task $step" else "Working", lead.task).join()
        val note = base(lead).setVisibility(Notification.VISIBILITY_PRIVATE)
            .setContentTitle(lead.title)
            .setContentText(if (large) listOf(does, more).join() else does)
            .setSubText(listOf(lead.computerName, if (large) "" else more).join().ifEmpty { null })
            // Without tasks to count: how long it has worked, while that is known.
            .setUsesChronometer(of == 0 && lead.heard == null)
        if (Build.VERSION.SDK_INT < 36) return if (of > 0) note.setProgress(of, at, false) else note
        if (of > 0) {
            // More would be too small to tell apart.
            val parts = if (of <= PARTS) List(of) { 1 } else listOf(of)
            val bar = Notification.ProgressStyle().setProgress(at)
                .setProgressSegments(parts.map { Notification.ProgressStyle.Segment(it).setColor(accent()) })
            note.setStyle(bar).setShortCriticalText(step)
        }
        // `setRequestPromotedOngoing` came with 36.1. Without the user's leave it stays a usual one.
        return note.addExtras(Bundle().apply { putBoolean("android.requestPromotedOngoing", true) })
    }

    private fun List<String>.join() = filter { it.isNotEmpty() }.joinToString(" · ")

    private fun accent() = app.prefs.accent(app.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES)

    private fun heard(at: Long) = "Last heard at ${DateFormat.getTimeFormat(app).format(Date(at))}"

    companion object {
        const val ID = 1

        /** Milliseconds between two looks at the same work. */
        private const val PAUSE = 10_000L
        private const val PARTS = 12
    }
}
