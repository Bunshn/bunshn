package dev.bunshn.mobile

import android.Manifest
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Parcelable
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.OpenMultipleDocuments
import androidx.activity.result.contract.ActivityResultContracts.PickMultipleVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.activity.result.contract.ActivityResultContracts.TakePicture
import androidx.core.content.FileProvider
import java.io.File
import java.nio.ByteBuffer
import java.util.UUID
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Picked

/** In the cache: copies on their way to the core, and the photo that the camera app writes. */
const val PICKED = "picked"
const val CAMERA = "camera"

/** The most files of a message, and the most bytes of one; the core has the last word. */
private const val FILES = 10
private const val BYTES = 10L shl 20

/** The most bytes of a photo that is made smaller, and its longest side then. */
private const val PHOTO_BYTES = 100L shl 20
private const val PIXELS = 2048

/** A message box: that of the chat `key` on `computer`. */
data class Here(val computer: String, val key: String)

/** What another app shared: its files, while they are copied, and its text. */
class Shared(val count: Int, val text: String, val files: Deferred<List<Picked>>) {
    val what = when {
        count == 0 -> "“${text.trim().lineSequence().first().take(60)}”"
        count == 1 -> "the file"
        else -> "$count files"
    }
}

/** Asks the user for photos and files. It is made with the activity, so that an answer arrives also
 * when Android ended the app meanwhile, as it may while the camera is open. */
class Picker(private val activity: MainActivity) {
    private val app get() = activity.application as App

    /** Who it is for, and the photo being taken. */
    private var chat: Here? = null
    private var shot = ""

    /** The app was ended meanwhile, and the chat closed with it. */
    private var again = false

    private val photos = activity.registerForActivityResult(PickMultipleVisualMedia(FILES), ::took)
    private val files = activity.registerForActivityResult(OpenMultipleDocuments(), ::took)
    private val camera = activity.registerForActivityResult(TakePicture()) { taken ->
        val file = File(File(activity.cacheDir, CAMERA), shot)
        if (taken) give { listOf(photo(it, file)) } else file.delete()
    }
    private val allowed = activity.registerForActivityResult(RequestPermission()) {
        if (it) shoot() else say("Allow the camera to take a photo")
    }

    fun save(state: Bundle) {
        chat?.let { state.putStringArray(KEY, arrayOf(it.computer, it.key, shot)) }
    }

    fun restore(state: Bundle?) {
        val (computer, key, name) = state?.getStringArray(KEY) ?: return
        chat = Here(computer, key)
        shot = name
        again = app.here() == null
    }

    fun photos() = ask(photos, PickVisualMediaRequest(PickVisualMedia.ImageOnly))
    fun files() = ask(files, arrayOf("*/*"))
    fun camera() = ask(allowed, Manifest.permission.CAMERA)

    private fun <T> ask(launcher: ActivityResultLauncher<T>, what: T) {
        chat = app.here() ?: return
        again = false
        // A phone may have no app for it.
        runCatching { launcher.launch(what) }.onFailure { say("No app on this phone can do that") }
    }

    private fun shoot() {
        val dir = File(activity.cacheDir, CAMERA).apply { mkdirs() }
        shot = "photo-${System.currentTimeMillis() / 1000}.jpg"
        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.camera", File(dir, shot))
        runCatching { camera.launch(uri) }.onFailure { say("No camera app on this phone") }
    }

    private fun took(uris: List<Uri>) {
        if (uris.isNotEmpty()) give { copyIn(it, uris) }
    }

    private fun give(files: suspend (Context) -> List<Picked>) {
        val to = chat ?: return
        val app = app
        app.attach(to) { files(app) }
        if (again && app.here() == null) app.core.openUnsent(to.key)
        again = false
    }

    private fun say(what: String) = Toast.makeText(activity, what, Toast.LENGTH_LONG).show()

    private companion object {
        const val KEY = "picking"
    }
}

/** The files of a share that this app may read on behalf of the other one: only what a provider of
 * another app gives. A path, or our own provider, would hand out what is ours. */
fun sharedFiles(context: Context, intent: Intent): List<Uri> {
    // Whatever another app put in there may not even be readable.
    @Suppress("DEPRECATION")
    val given = runCatching {
        if (intent.action == Intent.ACTION_SEND) listOf(intent.getParcelableExtra<Parcelable>(Intent.EXTRA_STREAM))
        else intent.getParcelableArrayListExtra<Parcelable>(Intent.EXTRA_STREAM).orEmpty()
    }.getOrDefault(emptyList())
    return given.filterIsInstance<Uri>().filter {
        val owner = it.authority?.substringAfterLast('@').orEmpty()
        it.scheme == "content" && owner.isNotEmpty() && !owner.startsWith(context.packageName, ignoreCase = true)
    }.take(FILES + 1)
}

/** Copy what the user picked, before the other app lets go of it. */
suspend fun copyIn(context: Context, uris: List<Uri>): List<Picked> = withContext(Dispatchers.IO) {
    uris.take(FILES + 1).map { uri ->
        val resolver = context.contentResolver
        var name = ""
        var size = 0L
        runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
                if (it.moveToFirst()) {
                    name = it.getString(0).orEmpty()
                    size = it.getLong(1)
                }
            }
        }
        val type = runCatching { resolver.getType(uri) }.getOrNull().orEmpty()
        name = name.ifBlank { uri.lastPathSegment.orEmpty() }
        val isPhoto = type.startsWith("image/") && type != "image/gif" && type != "image/svg+xml"
        val most = if (isPhoto) PHOTO_BYTES else BYTES
        val file = File(File(context.cacheDir, PICKED).apply { mkdirs() }, UUID.randomUUID().toString())
        // The size it says may be missing or wrong.
        val copied = size <= most && runCatching {
            resolver.openInputStream(uri)!!.use { from ->
                file.outputStream().use { to ->
                    val buffer = ByteArray(64 shl 10)
                    var left = most
                    while (true) {
                        val n = from.read(buffer)
                        if (n < 0) break
                        left -= n
                        require(left >= 0)
                        to.write(buffer, 0, n)
                    }
                }
            }
        }.isSuccess
        if (!copied) file.delete()
        when {
            !copied -> Picked(name, "", maxOf(size, 0).toULong(), "", false)
            isPhoto -> photo(context, file, name)
            else -> Picked(name, file.path, file.length().toULong(), "", false)
        }
    }
}

/** A photo with its smaller copy. If that cannot be made the copy is empty, and the core refuses the
 * photo: it would go with its location otherwise. */
private suspend fun photo(context: Context, file: File, name: String = file.name) = withContext(Dispatchers.IO) {
    val small = File(File(context.cacheDir, PICKED).apply { mkdirs() }, "${UUID.randomUUID()}.jpg")
    runCatching {
        val bitmap = photo(file.readBytes(), PIXELS)
        // A JPEG has no transparency: that would turn black.
        val flat = if (!bitmap.hasAlpha()) bitmap else {
            Bitmap.createBitmap(bitmap.width, bitmap.height, Bitmap.Config.ARGB_8888).also {
                Canvas(it).apply { drawColor(Color.WHITE) }.drawBitmap(bitmap, 0f, 0f, null)
            }
        }
        small.outputStream().use { flat.compress(Bitmap.CompressFormat.JPEG, 85, it) }
    }.onFailure { small.writeBytes(ByteArray(0)) }
    Picked(name, file.path, file.length().toULong(), small.path, hasNoLocation(file))
}

/** Only where Android can tell: in a JPEG or HEIC. */
private fun hasNoLocation(file: File) = runCatching {
    val type = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        .also { BitmapFactory.decodeFile(file.path, it) }.outMimeType
    val known = type == "image/jpeg" || (type == "image/heic" && Build.VERSION.SDK_INT >= 28)
    // The photo picker leaves the fields and blanks what is in them.
    val at = FloatArray(2)
    known && !(ExifInterface(file.path).getLatLong(at) && at.any { it != 0f && !it.isNaN() })
}.getOrDefault(false)

/** A picture the right way up, with no side longer than `most`. */
fun photo(bytes: ByteArray, most: Int): Bitmap {
    if (Build.VERSION.SDK_INT >= 28) {
        return ImageDecoder.decodeBitmap(ImageDecoder.createSource(ByteBuffer.wrap(bytes))) { decoder, info, _ ->
            val scale = most / maxOf(info.size.width, info.size.height).toFloat()
            if (scale < 1) decoder.setTargetSize(
                maxOf(1, (info.size.width * scale).toInt()), maxOf(1, (info.size.height * scale).toInt()),
            )
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        }
    }
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    val longest = maxOf(bounds.outWidth, bounds.outHeight)
    val fit = BitmapFactory.Options().apply {
        inSampleSize = 1
        while (longest / (inSampleSize * 2) >= most) inSampleSize *= 2
    }
    val bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, fit) ?: error("Not a picture")
    val turned = runCatching {
        ExifInterface(bytes.inputStream()).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
    }.getOrDefault(ExifInterface.ORIENTATION_NORMAL)
    val scale = minOf(1f, most / maxOf(bitmap.width, bitmap.height).toFloat())
    val how = Matrix().apply {
        setScale(scale, scale)
        when (turned) {
            ExifInterface.ORIENTATION_ROTATE_90 -> postRotate(90f)
            ExifInterface.ORIENTATION_ROTATE_180 -> postRotate(180f)
            ExifInterface.ORIENTATION_ROTATE_270 -> postRotate(270f)
        }
    }
    return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, how, true)
}
