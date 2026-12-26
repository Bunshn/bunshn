package dev.bunshn.mobile

import android.content.Context
import java.io.File

/** To try an update: the file `update-feed` holds an address that stands in for GitHub. Debug builds only. */
fun updateFeed(context: Context): String? =
    File(context.filesDir, "update-feed").takeIf { it.exists() }?.readText()?.trim()
