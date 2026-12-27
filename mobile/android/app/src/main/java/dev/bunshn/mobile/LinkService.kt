package dev.bunshn.mobile

import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch

/**
 * Keeps the process, and with it the core's connections, alive while the app is closed, so
 * "needs your approval" still arrives. It does no work of its own.
 */
class LinkService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val app = application as App
        val note = app.live.note()
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(Live.ID, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(Live.ID, note)
        }
        app.live.on = true
        return START_STICKY
    }

    override fun onDestroy() {
        (application as App).live.on = false
    }
}

/** Allow or Deny was tapped on a notification, or it was swiped away. */
class AnswerAlert : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as App
        val done = goAsync()
        MainScope().launch {
            try {
                app.answerAlert(intent)
            } finally {
                done.finish()
            }
        }
    }
}
