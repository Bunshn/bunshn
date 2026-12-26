package dev.bunshn.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Process
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.viewinterop.AndroidView
import java.io.File
import java.net.DatagramSocket

/** The page on its way to the other process: an intent would be too small for it. */
private fun handover(context: Context) = File(context.cacheDir, "page.html")

/** Shows a page an agent wrote. */
fun openPage(context: Context, src: String) {
    // Before that, the manifest cannot take the network from a process.
    if (Build.VERSION.SDK_INT < 30) {
        Toast.makeText(context, "Pages need Android 11 or newer", Toast.LENGTH_SHORT).show()
        return
    }
    handover(context).writeText(src)
    context.startActivity(Intent(context, PageActivity::class.java))
}

/**
 * A page an agent wrote, in a process that has no network (AndroidManifest.xml). A page knows more
 * ways out than the settings of a web view close: video calls and name lookups, for two.
 */
class PageActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        open += 1
        val online = runCatching { DatagramSocket().close() }.isSuccess
        val page = handover(this)
        // Android ended this process while another app was on screen: the page is gone.
        if (online || !page.exists()) return finish()
        val src = page.readText()
        page.delete()
        show(Prefs(this)) { Titled("HTML page", ::finish) { Page(src) } }
    }

    override fun onDestroy() {
        super.onDestroy()
        open -= 1
        // Gives the web view's memory back, unless the next page comes at once.
        if (isFinishing) Handler(mainLooper).postDelayed({ if (open == 0) Process.killProcess(Process.myPid()) }, 5_000)
    }

    private companion object {
        var open = 0
    }
}

// Nothing but what the page itself holds: inline styles and scripts, `data:` images and fonts.
private const val CSP = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; " +
    "style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:; form-action 'none'\">"

/** Untrusted: no network, no files, no way out of the page. */
@SuppressLint("SetJavaScriptEnabled")
@Composable
private fun Page(src: String) {
    AndroidView({ context ->
        WebView(context).apply {
            settings.javaScriptEnabled = true
            settings.blockNetworkLoads = true
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true
            }
            // Our own head comes first: the CSP only counts in a head, and before the page's own
            // anything can stand. The parser passes over the page's second one.
            val page = "<!doctype html><html><head>$CSP</head><body>$src</body></html>"
            loadDataWithBaseURL(null, page, "text/html", "utf-8", null)
        }
    }, Modifier.fillMaxSize(), onRelease = WebView::destroy)
}
