package dev.bunshn.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.util.LruCache
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.UriHandler
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.net.URL
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.CoreException

/** What a reply points to, opened over the chat: an image, a file or a page. */
object Peek {
    /** The open thread: image paths are relative to its workspace. */
    var thread = ""
    var image by mutableStateOf<String?>(null)
    var file by mutableStateOf<String?>(null)
    var html by mutableStateOf<String?>(null)
}

private val IMAGE = Regex("\\.(png|jpe?g|gif|webp|bmp|svg)$", RegexOption.IGNORE_CASE)

/** Decoded images by thread and source, 48 MiB at most. */
private val bitmaps = object : LruCache<String, Bitmap>(48 shl 20) {
    override fun sizeOf(key: String, value: Bitmap) = value.byteCount
}

private fun isWeb(src: String) = src.startsWith("http://") || src.startsWith("https://")

private fun name(path: String) = path.substringAfterLast('/').substringAfterLast('\\')

private fun why(e: Exception) = (e as? CoreException.Failed)?.why ?: e.message ?: "Failed"

/** A link in a reply: web addresses go to the browser, paths open here. */
fun open(context: Context, uri: String) {
    when {
        isWeb(uri) || uri.startsWith("mailto:") ->
            runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(uri))) }

        IMAGE.containsMatchIn(uri) -> Peek.image = uri
        else -> Peek.file = uri
    }
}

/** Markdown inside opens its links with [open]. */
@Composable
fun Links(content: @Composable () -> Unit) {
    val context = LocalContext.current
    val handler = remember(context) {
        object : UriHandler {
            override fun openUri(uri: String) = open(context, uri)
        }
    }
    CompositionLocalProvider(LocalUriHandler provides handler, content = content)
}

private suspend fun load(app: App, src: String): Bitmap {
    val key = "${Peek.thread}\n$src"
    bitmaps.get(key)?.let { return it }
    val bytes = if (isWeb(src)) {
        withContext(Dispatchers.IO) { URL(src).openStream().use { it.readBytes() } }
    } else {
        app.core.image(src)
    }
    val bitmap = withContext(Dispatchers.Default) {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        // A photo at full size would not fit in memory.
        val fit = BitmapFactory.Options().apply {
            inSampleSize = 1
            while (maxOf(bounds.outWidth, bounds.outHeight) / inSampleSize > 2400) inSampleSize *= 2
        }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, fit)
    } ?: error("Not an image the phone can draw")
    bitmaps.put(key, bitmap)
    return bitmap
}

/** The image of `src` (null while loading) and why it failed. */
@Composable
private fun image(app: App, src: String): Pair<Bitmap?, String?> {
    var bitmap by remember(src) { mutableStateOf(bitmaps.get("${Peek.thread}\n$src")) }
    var error by remember(src) { mutableStateOf<String?>(null) }
    LaunchedEffect(src) {
        if (bitmap == null) {
            try {
                bitmap = load(app, src)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = why(e)
            }
        }
    }
    return bitmap to error
}

/** The one look of everything shown beside a reply's text: pictures, pages, files, approvals. */
@Composable
fun Frame(modifier: Modifier = Modifier, onClick: (() -> Unit)? = null, content: @Composable () -> Unit) {
    val shape = MaterialTheme.shapes.large
    Surface(
        modifier.clip(shape).then(if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier),
        shape = shape, color = MaterialTheme.colorScheme.surfaceContainerLow,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant), content = content,
    )
}

/** A line in a [Frame]: loading or failed. */
@Composable
fun FrameNote(text: String) {
    Text(
        text, Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
        color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall,
    )
}

/** The images and files a reply names: images drawn (tap to zoom), files as chips. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Attached(app: App, images: List<String>, files: List<String>) {
    images.forEach { src ->
        val (bitmap, error) = image(app, src)
        Frame(Modifier.fillMaxWidth(), onClick = if (bitmap != null) ({ Peek.image = src }) else null) {
            when {
                bitmap != null -> Image(
                    bitmap.asImageBitmap(), name(src), Modifier.fillMaxWidth(),
                    contentScale = ContentScale.FillWidth,
                )

                error != null -> FrameNote("${name(src)}: $error")
                else -> FrameNote("Loading ${name(src)}…")
            }
        }
    }
    if (files.isNotEmpty()) {
        val code = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            files.forEach { path ->
                Frame(onClick = { Peek.file = path }) {
                    Text(name(path), Modifier.padding(horizontal = 10.dp, vertical = 6.dp), style = code)
                }
            }
        }
    }
}

/** The open image, file or page, each over the whole screen. */
@Composable
fun Peeks(app: App) {
    Peek.image?.let { src -> Full(name(src), { Peek.image = null }) { Zoom(app, src) } }
    Peek.file?.let { path -> Full(name(path).substringBefore(':'), { Peek.file = null }) { FileText(app, path) } }
    Peek.html?.let { src -> Full("HTML page", { Peek.html = null }) { Page(src) } }
}

@Composable
private fun Full(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    Dialog(onClose, DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.fillMaxSize()) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClose) { Icon(Icons.Default.Close, "Close") }
                    Text(
                        title, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.titleSmall,
                    )
                }
                content()
            }
        }
    }
}

/** Pinch to zoom, drag to pan, double tap for 3x and back. */
@Composable
private fun Zoom(app: App, src: String) {
    val (bitmap, error) = image(app, src)
    if (bitmap == null) {
        Text(error ?: "Loading…", Modifier.padding(16.dp))
        return
    }
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    val state = rememberTransformableState { zoom, pan, _ ->
        scale = (scale * zoom).coerceIn(1f, 8f)
        offset = if (scale == 1f) Offset.Zero else offset + pan
    }
    Image(
        bitmap.asImageBitmap(), name(src),
        Modifier.fillMaxSize()
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = {
                    scale = if (scale > 1f) 1f else 3f
                    offset = Offset.Zero
                })
            }
            .transformable(state)
            .graphicsLayer(scaleX = scale, scaleY = scale, translationX = offset.x, translationY = offset.y),
        contentScale = ContentScale.Fit,
    )
}

@Composable
private fun FileText(app: App, path: String) {
    var lines by remember(path) { mutableStateOf<List<String>?>(null) }
    var note by remember(path) { mutableStateOf("Loading…") }
    LaunchedEffect(path) {
        try {
            val file = app.core.file(path)
            lines = file.text.lines()
            note = if (file.truncated) "Only the start of this large file is shown." else ""
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            note = why(e)
        }
    }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val code = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(12.dp)) {
        itemsIndexed(lines.orEmpty()) { i, line ->
            Row {
                Text("${i + 1}", Modifier.width(40.dp).padding(end = 8.dp), color = muted, style = code, textAlign = TextAlign.End)
                Text(line, style = code)
            }
        }
        if (note.isNotEmpty()) item { Text(note, Modifier.padding(top = 8.dp), color = muted) }
    }
}

// Nothing but what the page itself holds: inline styles and scripts, `data:` images and fonts.
private const val CSP = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; " +
    "style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:\">"

/** A page an agent wrote. Untrusted: no network, no files, no way out of the page. */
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
            val head = Regex("<head[^>]*>", RegexOption.IGNORE_CASE).find(src)
            val page = head?.let { src.replaceRange(it.range, it.value + CSP) } ?: (CSP + src)
            loadDataWithBaseURL(null, page, "text/html", "utf-8", null)
        }
    }, Modifier.fillMaxSize())
}
