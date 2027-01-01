package dev.bunshn.mobile

import android.app.ActivityManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.text.format.DateFormat
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.Date
import kotlin.coroutines.cancellation.CancellationException
import kotlin.random.Random
import kotlin.random.nextUInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Apk
import uniffi.bunshn_mobile_core.Offer
import uniffi.bunshn_mobile_core.Refused
import uniffi.bunshn_mobile_core.updateAgain
import uniffi.bunshn_mobile_core.updateCheckApk
import uniffi.bunshn_mobile_core.updateCheckFile
import uniffi.bunshn_mobile_core.updateFind
import uniffi.bunshn_mobile_core.updateFollows
import uniffi.bunshn_mobile_core.updateLooks
import uniffi.bunshn_mobile_core.updateReleasesUrl
import uniffi.bunshn_mobile_core.updateUrlAllowed

const val WEBSITE = "https://bunshn.dev/#mobile"
private const val EVERY = 4 * 60 * 60 * 1000L
private const val PAGES = 5

/** GitHub answers no more requests from this network until then. */
private class Limited(val until: Long) : Exception()

/**
 * The app's own updates (docs/RELEASING.md "Phone app"): look on GitHub when the app is opened,
 * download, and install while nobody is using it. The Rust core decides what to take.
 */
class AppUpdate(private val app: App) {
    enum class Step { IDLE, CHECKING, AVAILABLE, DOWNLOADING, READY, INSTALLING, FAILED, REFUSED }

    var step by mutableStateOf(Step.IDLE)
        private set
    private var offer by mutableStateOf<Offer?>(null)
    private var why by mutableStateOf("")
    private var percent by mutableIntStateOf(0)

    /** The dialog that says why Android is about to ask. */
    var asking by mutableStateOf(false)
        private set

    /** The user tapped "Install" while something typed is only on the phone. */
    var losing by mutableStateOf(false)
        private set

    /** The user waits for it: their computer is too new for this app. */
    private var wanted = false

    /** The permission screen of Android is up. */
    private var away = false

    private val scope = MainScope()
    private var work: Job? = null
    private var waiting: Job? = null
    private val store = app.getSharedPreferences("update", Context.MODE_PRIVATE)
    private val dir = File(app.noBackupFilesDir, "updates")
    val installed: String = app.packageManager.getPackageInfo(app.packageName, 0).versionName.orEmpty()
    private val looks = updateLooks(installed)

    /** The version whose notice the user put away. */
    var put by mutableStateOf(store.getString("put", null))
        private set

    init {
        offer = store.getString("version", null)?.takeIf { looks && updateFollows(it, installed) }?.let {
            Offer(it, store.getString("url", "")!!, store.getString("sha256", "")!!, store.getLong("size", 0).toULong())
        }
        keepOnly(offer)
        rest()
    }

    // By digest too: a release whose file was swapped must not go on from the old one's bytes.
    private fun name(offer: Offer) = "${offer.version}-${offer.sha256.take(16)}"

    private fun apkFile(offer: Offer) = File(dir, "${name(offer)}.apk")

    private fun partFile(offer: Offer) = File(dir, "${name(offer)}.part")

    /** Digests of downloads that were no good: not fetched again. */
    private fun refused(): Set<String> = store.getStringSet("refused", null).orEmpty()

    private fun refuse(offer: Offer) =
        store.edit().putStringSet("refused", refused() + offer.sha256).apply()

    private fun keepOnly(offer: Offer?) {
        dir.listFiles()?.filter { offer == null || it != apkFile(offer) && it != partFile(offer) }?.forEach { it.delete() }
    }

    /** Where things stand when nothing is going on. */
    private fun rest() {
        val its = offer
        step = when {
            its == null || its.sha256 in refused() -> Step.IDLE
            apkFile(its).exists() -> Step.READY
            else -> Step.AVAILABLE
        }
    }

    private fun keep(found: Offer?) {
        offer = found
        store.edit().putString("version", found?.version).putString("url", found?.url)
            .putString("sha256", found?.sha256).putLong("size", found?.size?.toLong() ?: 0).apply()
        keepOnly(found)
    }

    private val busy get() = work?.isActive == true || step == Step.INSTALLING

    /** The app is on screen: the only time it looks by itself. */
    fun opened() {
        waiting?.cancel()
        if (!looks || busy) return
        val since = System.currentTimeMillis() - store.getLong("checked", 0)
        // A clock that went back must not stop the looking.
        if (since !in 0 until EVERY) check(asked = false) else carryOn()
    }

    /** Back in front: a confirmation that was left without an answer sends none. */
    fun resumed() {
        if (step == Step.INSTALLING && work?.isActive != true) rest()
    }

    fun check(asked: Boolean = true) {
        if (!looks || busy) return
        step = Step.CHECKING
        work = scope.launch {
            try {
                val found = withContext(Dispatchers.IO) { newest() }
                store.edit().putLong("checked", System.currentTimeMillis()).remove("limited").apply()
                keep(found)
                rest()
                work = null
                carryOn()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Limited) {
                // So that the first opening after it looks.
                store.edit().putLong("checked", e.until - EVERY).putInt("limited", limited() + 1).apply()
                val at = DateFormat.getTimeFormat(app).format(Date(e.until))
                // It passes by itself: only who waits for the answer is told.
                if (!asked && !wanted) rest()
                else fail("GitHub is limiting requests from this network. Bunshn looks again when you open it after $at")
            } catch (e: Exception) {
                store.edit().putLong("checked", System.currentTimeMillis()).remove("limited").apply()
                fail(if (e is IOException) "GitHub cannot be reached" else why(e))
                // What is downloaded is still there to install.
                if (offer?.let { apkFile(it).exists() } == true) rest()
            }
        }
    }

    /** Does what needs no tap. */
    fun carryOn() {
        val metered = app.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered
        when {
            step == Step.AVAILABLE && (wanted || app.prefs.autoUpdate && !metered) -> download()
            step == Step.READY && wanted -> install()
            step == Step.IDLE && wanted -> website()
            step == Step.READY && !app.visible -> later()
        }
    }

    private fun website() {
        wanted = false
        app.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(WEBSITE)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    /** "Update" on the screen that says this app is too old for the computer. */
    fun tooOld() {
        if (!looks || step == Step.REFUSED) return website()
        wanted = true
        if (step == Step.AVAILABLE || step == Step.READY) carryOn() else check()
    }

    private fun fail(reason: String) {
        wanted = false
        why = reason
        step = Step.FAILED
    }

    fun retry() {
        val its = offer
        if (its == null || its.sha256 in refused()) check() else if (apkFile(its).exists()) install() else download()
    }

    fun download() {
        val its = offer ?: return
        if (busy) return
        percent = 0
        step = Step.DOWNLOADING
        work = scope.launch {
            val wrong = try {
                withContext(Dispatchers.IO) { fetch(its) }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                why(e)
            }
            if (wrong != null) return@launch fail(wrong)
            step = Step.READY
            work = null
            carryOn()
        }
    }

    private fun open(url: String, from: Long): HttpURLConnection {
        val feed = updateFeed(app)
        var at = url
        repeat(5) {
            if (!updateUrlAllowed(at, feed)) throw IOException("That address is not GitHub's")
            val connection = URL(at).openConnection() as HttpURLConnection
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 20_000
            connection.readTimeout = 60_000
            connection.setRequestProperty("User-Agent", "bunshn-mobile")
            if (from > 0) connection.setRequestProperty("Range", "bytes=$from-")
            if (connection.responseCode !in 300..399) return connection
            at = URL(URL(at), connection.getHeaderField("Location") ?: "").toString()
            connection.disconnect()
        }
        throw IOException("Too many redirects")
    }

    /** How many looks in a row met GitHub's limit. */
    private fun limited() = store.getInt("limited", 0)

    private fun limit(refused: HttpURLConnection): Long? {
        val its = Refused(
            refused.responseCode.toUShort(), refused.getHeaderField("Retry-After"),
            refused.getHeaderField("X-RateLimit-Remaining"), refused.getHeaderField("X-RateLimit-Reset"),
        )
        val now = System.currentTimeMillis().toULong()
        val random = Random.nextUInt().toUShort()
        return updateAgain(its, now, EVERY.toULong(), limited().toUInt(), random)?.toLong()
    }

    /** A page (from 1) of GitHub's list of releases. */
    private fun page(page: Int): String {
        val connection = open(updateReleasesUrl(page.toUInt(), updateFeed(app)), 0)
        if (connection.responseCode != 200) {
            limit(connection)?.let { throw Limited(it) }
            throw IllegalStateException("GitHub answered ${connection.responseCode}")
        }
        return connection.inputStream.use { String(it.readNBytesUpTo(4 shl 20)) }
    }

    /** For "What's new": the pages for as long as `more` wants the next, or null at GitHub's limit. */
    fun releases(more: (String) -> Boolean): List<String>? = try {
        val pages = mutableListOf<String>()
        for (page in 1..PAGES) {
            val text = page(page)
            pages.add(text)
            if (!more(text)) break
        }
        pages
    } catch (e: Limited) {
        null
    }

    /** The newer version that is out. */
    val offered get() = offer?.version?.takeIf { looks && updateFollows(it, installed) }

    private fun newest(): Offer? {
        val feed = updateFeed(app)
        var best: Offer? = null
        for (page in 1..PAGES) {
            val text = page(page)
            val found = updateFind(installed, text, feed, refused().toList())
            val its = found.offer
            if (its != null && best.let { it == null || updateFollows(its.version, it.version) }) best = its
            if (!found.more) break
        }
        return best
    }

    /** Gets the APK, going on where an earlier try was cut off. Returns why it is no good. */
    private suspend fun fetch(offer: Offer): String? {
        dir.mkdirs()
        val part = partFile(offer)
        val size = offer.size.toLong()
        if (part.length() >= size) part.delete()
        var have = part.length()
        val whole = have == 0L
        try {
            val connection = open(offer.url, have)
            when (connection.responseCode) {
                206 -> {}
                200 -> have = 0
                else -> return "GitHub answered ${connection.responseCode}"
            }
            connection.inputStream.use { input ->
                FileOutputStream(part, have > 0).use { output ->
                    val buffer = ByteArray(1 shl 16)
                    while (have <= size) {
                        val n = input.read(buffer)
                        if (n < 0) break
                        output.write(buffer, 0, n)
                        have += n
                        val now = (have * 100 / size).toInt()
                        if (now != percent) percent = now
                    }
                }
            }
        } catch (e: IOException) {
            return "The download was cut off"
        }
        if (have < size) return "The download was cut off"
        val damaged = updateCheckFile(part.path, offer)
        val wrong = damaged ?: checkApk(part, offer)
        // A download that was taken up again may be damaged here; try that one once more.
        if (wrong != null && (damaged == null || whole)) refuse(offer)
        if (wrong != null) part.delete() else if (!part.renameTo(apkFile(offer))) return "The download cannot be kept"
        return wrong
    }

    private fun apk(info: PackageInfo): Apk {
        @Suppress("DEPRECATION")
        val signers = (if (Build.VERSION.SDK_INT >= 28) info.signingInfo?.apkContentsSigners else null) ?: info.signatures
        @Suppress("DEPRECATION")
        val code = if (Build.VERSION.SDK_INT >= 28) info.longVersionCode else info.versionCode.toLong()
        return Apk(info.packageName, info.versionName.orEmpty(), code, signers.orEmpty().map { it.toByteArray() })
    }

    /** What Android reads in the file itself. */
    private fun checkApk(file: File, offer: Offer): String? {
        @Suppress("DEPRECATION")
        val flags = PackageManager.GET_SIGNATURES or
            if (Build.VERSION.SDK_INT >= 28) PackageManager.GET_SIGNING_CERTIFICATES else 0
        val packages = app.packageManager
        val its = packages.getPackageArchiveInfo(file.path, flags) ?: return "The download is not an app"
        return updateCheckApk(apk(packages.getPackageInfo(app.packageName, flags)), apk(its), offer.version)
    }

    /** What must not be lost to a restart that nobody asked for. */
    private fun held() = app.dictation.listening || app.dictation.writing || app.speaking > 0 || app.sent ||
        app.holds > 0 || app.prefs.readAloud && app.core.atWork() || answering() || app.core.holdsText()

    /** An answer begun on a card that is still there. */
    private fun answering() = app.answering.isNotEmpty() && app.core.asking().any { it in app.answering }

    /** Any window of ours in front, a page included. */
    private fun onScreen() = app.getSystemService(ActivityManager::class.java).runningAppProcesses.orEmpty()
        .any { it.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND }

    /** Whether it may install with nobody looking: Android would not ask. */
    private fun quietly() = Build.VERSION.SDK_INT >= 31 && app.prefs.autoUpdate && !away && !asking &&
        app.packageManager.canRequestPackageInstalls() && store.getString("asks", null) != offer?.version

    /** Something that held an install back may have ended. */
    fun later() {
        if (step != Step.READY || app.visible || waiting?.isActive == true) return
        waiting = scope.launch {
            // Not for a quick look at another app.
            delay(5_000)
            waiting = null
            if (step == Step.READY && !onScreen() && quietly() && !held()) commit(quiet = true)
        }
    }

    /** "Install". */
    fun install(anyway: Boolean = false) {
        wanted = false
        losing = false
        val its = offer ?: return
        if (busy || !apkFile(its).exists()) return
        if (app.busy()) return
        if (!app.packageManager.canRequestPackageInstalls()) {
            asking = true
        } else if (!anyway && app.core.holdsText()) {
            losing = true
        } else {
            commit(quiet = false)
        }
    }

    private fun commit(quiet: Boolean) {
        val its = offer ?: return
        step = Step.INSTALLING
        work = scope.launch {
            val installer = app.packageManager.packageInstaller
            var id = -1
            var wrong: String? = null
            try {
                wrong = withContext(Dispatchers.IO) {
                    val file = apkFile(its)
                    updateCheckFile(file.path, its) ?: checkApk(file, its)?.also { refuse(its) } ?: run {
                        installer.mySessions.forEach { runCatching { installer.abandonSession(it.sessionId) } }
                        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
                        params.setAppPackageName(app.packageName)
                        params.setSize(its.size.toLong())
                        if (Build.VERSION.SDK_INT >= 31) {
                            params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
                        }
                        id = installer.createSession(params)
                        // The same bytes are summed again on their way to Android.
                        val sum = MessageDigest.getInstance("SHA-256")
                        installer.openSession(id).use { session ->
                            session.openWrite("app", 0, its.size.toLong()).use { output ->
                                file.inputStream().use { input ->
                                    val buffer = ByteArray(1 shl 16)
                                    while (true) {
                                        val n = input.read(buffer)
                                        if (n < 0) break
                                        sum.update(buffer, 0, n)
                                        output.write(buffer, 0, n)
                                    }
                                }
                                session.fsync(output)
                            }
                        }
                        if (sum.digest().joinToString("") { "%02x".format(it) } == its.sha256) null
                        else "The download is damaged or changed"
                    }
                }
                if (wrong != null) {
                    apkFile(its).delete()
                } else if (quiet && (onScreen() || held())) {
                    installer.abandonSession(id)
                    step = Step.READY
                    return@launch
                } else {
                    val status = Intent(app, InstallStatus::class.java)
                    val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                        if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
                    installer.openSession(id).use {
                        it.commit(PendingIntent.getBroadcast(app, id, status, flags).intentSender)
                    }
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                wrong = why(e)
            }
            if (wrong != null) {
                runCatching { installer.abandonSession(id) }
                fail(wrong)
            }
        }
    }

    /** What Android says about a commit. */
    fun answered(intent: Intent) {
        val id = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
        when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirm = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                if (confirm != null && app.visible) {
                    // Or a confirmation left open earlier, of a session that is gone, comes back instead.
                    app.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
                } else {
                    // Nobody to ask: this one waits for a tap.
                    store.edit().putString("asks", offer?.version).apply()
                    runCatching { app.packageManager.packageInstaller.abandonSession(id) }
                    step = Step.READY
                }
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            // The user said no, or a newer try took its place.
            PackageInstaller.STATUS_FAILURE_ABORTED -> if (step == Step.INSTALLING) rest()
            else -> fail(intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "Android did not install it")
        }
    }

    fun dismiss() {
        put = offer?.version
        store.edit().putString("put", put).apply()
    }

    val ready get() = offer?.version?.takeIf { step == Step.READY }

    /** One line that says where things stand. */
    fun line(): String {
        val version = offer?.version
        return when (step) {
            Step.IDLE -> if (looks) "Up to date" else "A local build: it does not update itself"
            Step.CHECKING -> "Looking for a newer version"
            Step.AVAILABLE -> "$version is available"
            Step.DOWNLOADING -> "Downloading $version, $percent%"
            Step.READY -> "$version is ready"
            Step.INSTALLING -> "Installing $version"
            Step.FAILED -> "${if (version == null) "The check" else version} failed: $why"
            Step.REFUSED -> "Android does not let Bunshn install apps. Get updates from the website"
        }
    }

    /** The dialogs of an install, wherever the user is. */
    @Composable
    fun Dialogs() {
        val settings = rememberLauncherForActivityResult(StartActivityForResult()) {
            away = false
            if (app.packageManager.canRequestPackageInstalls()) {
                rest()
                install()
            } else step = Step.REFUSED
        }
        if (asking) {
            val refuse = {
                asking = false
                step = Step.REFUSED
            }
            AlertDialog(
                refuse,
                text = { Text("Android asks you to allow Bunshn to install apps, so that it can install its own updates.") },
                confirmButton = {
                    TextButton({
                        asking = false
                        away = true
                        settings.launch(
                            Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${app.packageName}"))
                        )
                    }) { Text("Continue") }
                },
                dismissButton = { TextButton(refuse) { Text("Not now") } },
            )
        }
        if (losing) AlertDialog(
            { losing = false },
            text = { Text("What you typed is not on your computer yet. Installing now loses it.") },
            confirmButton = { TextButton({ install(anyway = true) }) { Text("Install") } },
            dismissButton = { TextButton({ losing = false }) { Text("Not now") } },
        )
    }

    /** The one button that goes with `line`. */
    @Composable
    fun Button() {
        when (step) {
            Step.AVAILABLE -> TextButton({ download() }) { Text("Download") }
            Step.READY -> TextButton({ install() }) { Text("Install") }
            Step.FAILED -> TextButton({ retry() }) { Text("Try again") }
            Step.REFUSED -> {
                TextButton({ website() }) { Text("Website") }
                TextButton({
                    rest()
                    install()
                }) { Text("Try again") }
            }
            else -> {}
        }
    }

    /** A small notice where the user is anyway. */
    @Composable
    fun Notice() {
        val version = ready?.takeIf { it != put } ?: return
        Note(
            R.drawable.smartphone, "$version is ready", under = "Tap to see what's new",
            modifier = Modifier.clickable { app.news.open = true },
        ) {
            TextButton({ install() }) { Text("Install") }
            IconButton({ dismiss() }, Modifier.size(32.dp)) {
                Icon(painterResource(R.drawable.x), "Dismiss", Modifier.size(16.dp))
            }
        }
    }
}

/** At most `max` bytes, and an error for more. */
private fun java.io.InputStream.readNBytesUpTo(max: Int): ByteArray {
    val out = java.io.ByteArrayOutputStream()
    val buffer = ByteArray(1 shl 16)
    while (true) {
        val n = read(buffer)
        if (n < 0) return out.toByteArray()
        out.write(buffer, 0, n)
        check(out.size() <= max) { "GitHub's answer is too long" }
    }
}

/** Android's answers about an install. */
class InstallStatus : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = (context.applicationContext as App).update.answered(intent)
}

/**
 * After an update or a restart of the phone, Android starts the process for this and the service
 * comes back. `App.onCreate` asks for it too, but may run before Android allows it.
 */
class Replaced : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = (context.applicationContext as App).keepLink()
}
