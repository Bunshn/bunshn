package dev.bunshn.mobile

import androidx.activity.ComponentActivity
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import uniffi.bunshn_mobile_core.decodeQr
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/** The back camera's picture; calls `onCode` once with the first pairing link it sees. */
@Composable
fun Scanner(modifier: Modifier, onCode: (String) -> Unit) {
    val activity = LocalContext.current as ComponentActivity
    AndroidView(modifier = modifier, factory = { context ->
        val view = PreviewView(context)
        val found = AtomicBoolean(false)
        val cameras = ProcessCameraProvider.getInstance(context)
        cameras.addListener({
            val preview = Preview.Builder().build()
            preview.surfaceProvider = view.surfaceProvider
            val frames = ImageAnalysis.Builder()
                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                .build()
            frames.setAnalyzer(Executors.newSingleThreadExecutor()) { image ->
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
                if (text != null && text.startsWith("bunshn://") && found.compareAndSet(false, true)) {
                    view.post { onCode(text) }
                }
            }
            cameras.get().unbindAll()
            cameras.get().bindToLifecycle(activity, CameraSelector.DEFAULT_BACK_CAMERA, preview, frames)
        }, ContextCompat.getMainExecutor(context))
        view
    })
    DisposableEffect(Unit) {
        onDispose { ProcessCameraProvider.getInstance(activity).get().unbindAll() }
    }
}
