package dev.bunshn.mobile

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.format.DateFormat
import android.view.View
import android.widget.RemoteViews
import java.util.Date
import uniffi.bunshn_mobile_core.Glance
import uniffi.bunshn_mobile_core.Link

/** The widget was put on the home screen, or has another size. */
class Widget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) =
        (context.applicationContext as App).widgets.draw()

    override fun onAppWidgetOptionsChanged(context: Context, manager: AppWidgetManager, id: Int, options: Bundle) =
        (context.applicationContext as App).widgets.draw()
}

/** Draws the widgets when something changes, and only then: they never wake the phone. */
class Widgets(private val app: App) {
    private val main = Handler(Looper.getMainLooper())
    private val manager = AppWidgetManager.getInstance(app)

    /** What they show. */
    private var shown: Glance? = null
    private var waits = false

    private fun ids() = manager?.getAppWidgetIds(ComponentName(app, Widget::class.java)) ?: IntArray(0)

    /** Something has changed: several changes in a second are one. */
    fun changed() {
        if (waits) return
        waits = true
        main.postDelayed({
            waits = false
            val now = bare(app.core.glance())
            if (now != shown) redraw()
        }, 1000)
    }

    /** Before a computer has said anything, what they show is the best there is, with its time; not if
     * one has turned this phone away: its titles go. */
    fun redraw() {
        val now = app.core.glance()
        if (now.known || now.refused || app.core.link() == Link.Unpaired) draw()
    }

    /** Without what only the notification shows. */
    private fun bare(its: Glance) = its.copy(lead = null, working = 0u)

    fun draw() {
        val ids = ids()
        if (ids.isEmpty()) return
        val now = bare(app.core.glance())
        shown = now
        for (id in ids) manager.updateAppWidget(id, views(now, manager.getAppWidgetOptions(id)))
    }

    private fun views(now: Glance, size: Bundle): RemoteViews {
        val config = app.resources.configuration
        val upright = config.orientation != Configuration.ORIENTATION_LANDSCAPE
        val high = size.getInt(
            if (upright) AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT else AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT,
        )
        // Below the headline, each needs the room of two lines.
        val room = ((high - 48 * config.fontScale) / (40 * config.fontScale)).toInt().coerceIn(0, 3)
        val rows = if (app.prefs.widgetTitles) now.rows.take(room) else emptyList()
        val small = rows.isEmpty() || room < 2 || config.fontScale >= 1.3f
        val colour = app.prefs.paints(app)

        val views = RemoteViews(app.packageName, if (small) R.layout.widget_small else R.layout.widget)
        views.setInt(R.id.back, "setColorFilter", colour("background"))
        views.setInt(R.id.mark, "setColorFilter", colour("primary"))
        views.setInt(R.id.mic_back, "setColorFilter", colour("primary"))
        views.setInt(R.id.mic_mark, "setColorFilter", colour("primary-fg"))
        views.setTextColor(R.id.headline, colour("foreground"))
        views.setTextViewText(R.id.headline, headline(now))
        views.setOnClickPendingIntent(android.R.id.background, app.openApp())
        views.setOnClickPendingIntent(R.id.mic, dictate())

        val time = if (now.known) DateFormat.getTimeFormat(app).format(Date(now.heard ?: System.currentTimeMillis())) else ""
        if (small) {
            val names = if (app.prefs.widgetTitles) now.rows.filter { it.needsYou == now.rows[0].needsYou }.joinToString { it.title } else ""
            val under = listOf(time, names).filter { it.isNotEmpty() }.joinToString(" · ")
            views.setTextViewText(R.id.names, under)
            views.setTextColor(R.id.names, colour("muted-fg"))
            views.setViewVisibility(R.id.names, if (under.isEmpty()) View.GONE else View.VISIBLE)
            return views
        }
        views.setTextViewText(R.id.time, time)
        views.setTextColor(R.id.time, colour("muted-fg"))
        for ((n, its) in ROWS.withIndex()) {
            val row = rows.getOrNull(n)
            // One that is not there keeps the others from growing.
            views.setViewVisibility(its.row, if (n >= room) View.GONE else if (row == null) View.INVISIBLE else View.VISIBLE)
            if (row == null) continue
            views.setImageViewResource(its.dot, if (row.needsYou) R.drawable.widget_round else R.drawable.widget_works)
            views.setInt(its.dot, "setColorFilter", colour(if (row.needsYou) "warning" else "primary"))
            views.setTextViewText(its.title, row.title)
            views.setTextColor(its.title, colour("foreground"))
            views.setTextViewText(its.text, row.text)
            views.setTextColor(its.text, colour("muted-fg"))
            views.setOnClickPendingIntent(its.row, app.openApp(row.computer, row.threadId))
        }
        return views
    }

    private fun headline(now: Glance): String {
        if (app.core.link() == Link.Unpaired) return "Not paired yet"
        if (!now.known) return "Waiting for your computer"
        val waits = if (now.needsYou == 1u) "1 needs you" else "${now.needsYou} need you"
        val works = if (now.atWork == 1u) "1 works" else "${now.atWork} work"
        val both = listOfNotNull(waits.takeIf { now.needsYou > 0u }, works.takeIf { now.atWork > 0u })
        return both.joinToString(" · ").ifEmpty { "All quiet" }
    }

    /** Only this app can start it, and it takes nothing from who does. */
    private fun dictate() = PendingIntent.getActivity(
        app, 0, Intent(app, QuickActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
    )

    private class Row(val row: Int, val dot: Int, val title: Int, val text: Int)

    private companion object {
        val ROWS = listOf(
            Row(R.id.row1, R.id.dot1, R.id.title1, R.id.text1),
            Row(R.id.row2, R.id.dot2, R.id.title2, R.id.text2),
            Row(R.id.row3, R.id.dot3, R.id.title3, R.id.text3),
        )
    }
}
