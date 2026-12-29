package dev.bunshn.mobile

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.SystemClock
import android.util.LruCache
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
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
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.io.ByteArrayOutputStream
import java.net.URL
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Attached
import uniffi.bunshn_mobile_core.CoreException
import uniffi.bunshn_mobile_core.Link
import uniffi.bunshn_mobile_core.PadBlock
import uniffi.bunshn_mobile_core.Picture
import uniffi.bunshn_mobile_core.filePage

/** What a reply points to, opened over the chat: an image or a file. */
object Peek {
    /** The open thread: image paths are relative to its workspace. */
    var thread = ""
    var image by mutableStateOf<String?>(null)
    var file by mutableStateOf<String?>(null)

    /** The line of `file` that is shown, from 1. */
    var line: Int? = null

    /** The sub-thread that showed `file`, "" for one of the open chat. */
    var from = ""

    fun at(path: String, line: Int?, from: String = "") {
        if (IMAGE.containsMatchIn(path)) image = path
        else {
            this.line = line
            this.from = from
            file = path
        }
    }
}

private val MARKDOWN = Regex("\\.(md|markdown)$", RegexOption.IGNORE_CASE)
private val IMAGE = Regex("\\.(png|jpe?g|gif|webp|bmp|svg)$", RegexOption.IGNORE_CASE)

/** A decoded image, and when it was loaded. */
private class Cached(val bitmap: Bitmap) {
    val at = SystemClock.elapsedRealtime()
}

/** By thread and source, 48 MiB at most. */
private val bitmaps = object : LruCache<String, Cached>(48 shl 20) {
    override fun sizeOf(key: String, value: Cached) = value.bitmap.byteCount
}

private fun isWeb(src: String) = src.startsWith("http://") || src.startsWith("https://")

private fun name(path: String) =
    path.substringAfterLast('\n').substringAfterLast('/').substringAfterLast('\\')

private const val ATTACHED = "attached:"

/** Before the source of a diagram that is drawn, as [Peek.image]. */
const val DRAWN = "drawn:"

/** A file of a message box or of a sent message, as [Peek.image] and the pictures below take it. */
fun source(file: Attached) = "$ATTACHED${file.id}\n${file.name}"

/** What to tell the user about `e`. */
fun why(e: Exception) = when (e) {
    is CoreException.Failed -> e.why
    is CoreException.Behind -> e.why
    else -> e.message ?: "Failed"
}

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

private fun key(src: String, most: Int) = "${Peek.thread}\n$most\n$src"

/** A file of the workspace that was loaded a while ago: an agent may have drawn it anew. */
private fun old(src: String, key: String) = !src.startsWith(DRAWN) && !src.startsWith(ATTACHED) && !isWeb(src) &&
    bitmaps.get(key)?.let { SystemClock.elapsedRealtime() - it.at > 5_000 } == true

/** `most`: the pixels of its longest side, about. `again`: not the one that is cached. */
private suspend fun load(app: App, src: String, most: Int = 2400, again: Boolean = false): Bitmap {
    // Not kept: it is drawn anew for another theme.
    if (src.startsWith(DRAWN)) return withContext(Dispatchers.Default) {
        val png = (app.core.picture(src.removePrefix(DRAWN)) as? Picture.Ready)?.png ?: error("Not drawn yet")
        BitmapFactory.decodeByteArray(png, 0, png.size) ?: error("Not an image the phone can draw")
    }
    val key = key(src, most)
    if (!again) bitmaps.get(key)?.let { return it.bitmap }
    if (src.startsWith(ATTACHED)) {
        val bytes = app.core.attachment(src.removePrefix(ATTACHED).substringBefore('\n'))
        // A photo as it comes from a camera may lie on its side.
        val photo = withContext(Dispatchers.Default) { runCatching { photo(bytes, most) }.getOrNull() }
        return (photo ?: error("Not an image the phone can draw")).also { bitmaps.put(key, Cached(it)) }
    }
    val bytes = if (isWeb(src)) withContext(Dispatchers.IO) { download(src) } else app.core.image(src)
    val bitmap = withContext(Dispatchers.Default) {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        // A photo at full size would not fit in memory.
        val fit = BitmapFactory.Options().apply {
            inSampleSize = 1
            while (maxOf(bounds.outWidth, bounds.outHeight) / inSampleSize > most) inSampleSize *= 2
        }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, fit)
    } ?: error("Not an image the phone can draw")
    bitmaps.put(key, Cached(bitmap))
    return bitmap
}

/** A picture from the web, 20 MB at most. */
private fun download(src: String): ByteArray {
    val connection = URL(src).openConnection().apply {
        connectTimeout = 15_000
        readTimeout = 15_000
    }
    return connection.getInputStream().use { input ->
        val out = ByteArrayOutputStream()
        val buffer = ByteArray(64 shl 10)
        var n = input.read(buffer)
        while (n >= 0) {
            out.write(buffer, 0, n)
            if (out.size() > 20 shl 20) error("Larger than 20 MB")
            n = input.read(buffer)
        }
        out.toByteArray()
    }
}

/**
 * The image of `src` (null while loading) and why it failed. A failed one is tried once more each
 * time the link comes back, and when `tries` goes up.
 */
@Composable
fun image(app: App, src: String, most: Int = 2400, tries: Int = 0): Pair<Bitmap?, String?> {
    var bitmap by remember(src) { mutableStateOf(bitmaps.get(key(src, most))?.bitmap) }
    var error by remember(src) { mutableStateOf<String?>(null) }
    LaunchedEffect(src, tries) {
        error = null
        if (bitmap == null) {
            while (bitmap == null) {
                try {
                    bitmap = load(app, src, most)
                    error = null
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    error = why(e)
                    // Both wait for news of the core: nothing is polled.
                    app.version.first { app.core.link() != Link.Online }
                    app.version.first { app.core.link() == Link.Online }
                }
            }
        } else if (old(src, key(src, most))) {
            try {
                bitmap = load(app, src, most, again = true)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                // The old one stays.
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

/** Something a reply points to that waits for a tap. */
@Composable
fun Offer(what: String, action: String, onClick: () -> Unit) = Frame(Modifier.fillMaxWidth(), onClick) {
    Row(
        Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(what, Modifier.weight(1f))
        Text(action, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Medium)
    }
}

/** An image in the chat; a tap zooms it. */
@Composable
private fun Drawn(app: App, src: String) {
    var tries by remember(src) { mutableIntStateOf(0) }
    val (bitmap, error) = image(app, src, tries = tries)
    val tap = when {
        bitmap != null -> { -> Peek.image = src }
        error != null -> { -> tries += 1 }
        else -> null
    }
    Frame(Modifier.fillMaxWidth(), onClick = tap) {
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

/** The images and files a reply names: images drawn, files as chips. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun Attached(app: App, images: List<String>, files: List<String>) {
    images.forEach { src ->
        // The address can carry what the agent knows, and the site hears it: the user decides.
        var wanted by rememberSaveable(src) { mutableStateOf(!isWeb(src)) }
        if (wanted) Drawn(app, src)
        else Offer("Picture from ${runCatching { URL(src).host }.getOrDefault(src)}", "Show") { wanted = true }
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

/** The open image or file, each over the whole screen. */
@Composable
fun Peeks(app: App) {
    Peek.image?.let { src -> Full(if (src.startsWith(DRAWN)) "Diagram" else name(src), { Peek.image = null }) { Zoom(app, src) } }
    Peek.file?.let { path -> Full(name(path).substringBefore(':'), {
        Peek.file = null
        Peek.line = null
        Peek.from = ""
    }) { FileText(app, path, Peek.line) } }
}

@Composable
fun Full(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    Dialog(onClose, DialogProperties(usePlatformDefaultWidth = false)) { Titled(title, onClose, content) }
}

/** The licences of what the app is made of: a list, and the text of the one that was tapped. */
@Composable
fun Licences(onClose: () -> Unit) {
    val assets = LocalContext.current.assets
    val names = remember { assets.list("licences").orEmpty().toList() }
    var open by remember { mutableStateOf<String?>(null) }
    var lines by remember(open) { mutableStateOf(emptyList<String>()) }
    LaunchedEffect(open) {
        val name = open ?: return@LaunchedEffect
        lines = withContext(Dispatchers.IO) { assets.open("licences/$name").bufferedReader().use { it.readLines() } }
    }
    fun title(name: String) = name.removeSuffix(".txt").replace('-', ' ')
    Full(open?.let(::title) ?: "Licences", { if (open == null) onClose() else open = null }) {
        if (open == null) LazyColumn(Modifier.fillMaxSize()) {
            items(names) {
                Text(title(it), Modifier.fillMaxWidth().clickable { open = it }.padding(16.dp, 13.dp))
            }
        } else LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(16.dp)) {
            items(lines) { Text(it, style = MaterialTheme.typography.bodySmall) }
        }
    }
}

/** `content` over the whole window, under its title. */
@Composable
fun Titled(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    Surface(Modifier.fillMaxSize()) {
        Column(Modifier.systemBarsPadding()) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClose) { Icon(painterResource(R.drawable.x), "Close") }
                Text(
                    title, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.titleSmall,
                )
            }
            content()
        }
    }
}

/** Pinch to zoom, drag to pan, double tap for 3x and back. */
@Composable
private fun Zoom(app: App, src: String) {
    var tries by remember(src) { mutableIntStateOf(0) }
    val (bitmap, error) = image(app, src, tries = tries)
    if (bitmap == null) {
        Text(error ?: "Loading…", Modifier.clickable(enabled = error != null) { tries++ }.padding(16.dp))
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
private fun FileText(app: App, path: String, at: Int?) {
    var lines by remember(path) { mutableStateOf<List<String>?>(null) }
    var note by remember(path) { mutableStateOf("Loading…") }
    var over by remember(path) { mutableStateOf("") }
    val list = rememberLazyListState()
    val version = app.changes()
    // It grows while an agent writes it.
    val grown = remember(path, version) { app.core.grown(Peek.from, path) }
    var page by remember(path) { mutableStateOf<List<PadBlock>?>(null) }
    LaunchedEffect(path, grown) {
        val again = lines != null
        try {
            val file = if (Peek.from.isEmpty()) app.core.file(path) else app.core.document(Peek.from, path)
            if (at == null && MARKDOWN.containsMatchIn(path)) page = withContext(Dispatchers.Default) { filePage(file.text) }
            lines = file.text.lines()
            note = if (file.truncated) "Only the start of this large file is shown." else ""
            val count = lines.orEmpty().size
            if (at != null && at > count) over = "Line $at is not there any more: the file has $count lines now."
            // Some lines before it stay in sight.
            if (at != null && !again) list.scrollToItem((minOf(at, count) - 4).coerceAtLeast(0))
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            note = why(e)
        }
    }
    page?.let { blocks ->
        if (note.isNotEmpty()) FrameNote(note)
        return Blocks(app, blocks, version, online = false, onTick = null)
    }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    val code = MaterialTheme.typography.bodySmall.copy(fontFamily = LocalCodeFont.current)
    val mark = news(app.prefs).copy(alpha = .16f)
    if (over.isNotEmpty() && note.isEmpty()) FrameNote(over)
    LazyColumn(Modifier.fillMaxSize(), list, PaddingValues(12.dp)) {
        itemsIndexed(lines.orEmpty()) { i, line ->
            Row(if (i + 1 == at) Modifier.fillMaxWidth().background(mark) else Modifier) {
                Text("${i + 1}", Modifier.width(40.dp).padding(end = 8.dp), color = muted, style = code, textAlign = TextAlign.End)
                Text(line, style = code)
            }
        }
        if (note.isNotEmpty()) item { Text(note, Modifier.padding(top = 8.dp), color = muted) }
    }
}
