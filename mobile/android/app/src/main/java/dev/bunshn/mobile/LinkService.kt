package dev.bunshn.mobile

import android.app.Notification
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * Keeps the process, and with it the core's connection, alive while the app is closed, so
 * "needs your approval" still arrives. It does no work of its own.
 */
class LinkService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val app = application as App
        val note = Notification.Builder(this, App.LINK)
            .setSmallIcon(R.drawable.mark)
            .setContentTitle("Watching your agents")
            .setContentIntent(app.openApp())
            .setOngoing(true)
            .build()
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(1, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(1, note)
        }
        return START_STICKY
    }
}
