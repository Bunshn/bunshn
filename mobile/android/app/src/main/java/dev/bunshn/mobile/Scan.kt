package dev.bunshn.mobile

import androidx.activity.ComponentActivity
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import uniffi.bunshn_mobile_core.decodeQr
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/** Reads the pictures, one after the other. */
private val reader = Executors.newSingleThreadExecutor()

/**
 * The back camera's picture. Calls `onCode` once: with the first pairing link it sees, or with
 * null if there is no camera to use.
 */
@Composable
fun Scanner(modifier: Modifier, onCode: (String?) -> Unit) {
    val activity = LocalContext.current as ComponentActivity
    val cameras = remember { ProcessCameraProvider.getInstance(activity) }
    // It has called `onCode`, or is gone from the screen.
    val over = remember { AtomicBoolean(false) }
    AndroidView(modifier = modifier, factory = { context ->
        val view = PreviewView(context)
        fun end(code: String?) {
            if (over.compareAndSet(false, true)) view.post { onCode(code) }
        }
        cameras.addListener({
            if (over.get()) return@addListener
            val preview = Preview.Builder().build()
            preview.surfaceProvider = view.surfaceProvider
            val frames = ImageAnalysis.Builder()
                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                .build()
            frames.setAnalyzer(reader) { image ->
                // Plane 0 is the brightness; rows may be padded.
                val plane = image.planes[0]
                val (w, h) = image.width to image.height
                val luma = ByteArray(w * h)
                for (y in 0 until h) {
                    plane.buffer.position(y * plane.rowStride)
                    plane.buffer.get(luma, y * w, w)
                }
                image.close()
                val text = decodeQr(luma, w.toUInt(), h.toUInt())
                if (text != null && text.startsWith("bunshn://")) end(text)
            }
            runCatching {
                cameras.get().unbindAll()
                cameras.get().bindToLifecycle(activity, CameraSelector.DEFAULT_BACK_CAMERA, preview, frames)
            }.onFailure { end(null) }
        }, ContextCompat.getMainExecutor(context))
        view
    })
    DisposableEffect(Unit) {
        onDispose {
            over.set(true)
            // If they are not ready yet, no camera runs, and none will.
            if (cameras.isDone) runCatching { cameras.get().unbindAll() }
        }
    }
}
