package dev.bunshn.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Build
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import java.io.ByteArrayOutputStream
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Audio
import uniffi.bunshn_mobile_core.CoreException
import uniffi.bunshn_mobile_core.Detail
import uniffi.bunshn_mobile_core.Polish
import uniffi.bunshn_mobile_core.Voice
import uniffi.bunshn_mobile_core.loudness

/**
 * Speech on its way into the open chat's message box. It belongs to the app, not to the screen:
 * turning the phone must not cut it off, nor leave the mic on.
 */
class Dictation(private val app: App) {
    private val recorder = Recorder()
    private val scope = MainScope()
    private val clips = mutableStateListOf<Job>()
    private var limit: Job? = null
    private var into: ((String) -> Unit)? = null
    private var said: (suspend (ByteArray, Polish, Boolean) -> Unit)? = null

    /** The one that `into` is waiting for. */
    private var aside: Job? = null

    /** The screen that `into` belongs to. */
    private var by: Any? = null

    /** The mic is on for a screen that must stay. */
    val tied get() = listening && by != null

    /** First messages of new threads that are being written down. */
    private var firsts by mutableIntStateOf(0)
    val starts get() = firsts > 0

    /** The mic is on. */
    var listening by mutableStateOf(false)
        private set

    /** How loud the last moments were, from 0 to 1, the newest last. */
    val levels = mutableStateListOf<Float>()

    /** The length of the recording. */
    var seconds by mutableIntStateOf(0)
        private set
    var error by mutableStateOf("")
        private set

    /** What was said is on its way to text. */
    val writing get() = clips.isNotEmpty()

    /** What the words are for, to read on a page that is not its own. */
    var name by mutableStateOf("")
        private set

    /** `into` gets the words, if they are not for the message box; `said` the recording itself, with
     * how to tidy it and what `finish` was told. `by`: whoever ends it with `leave`. */
    fun start(name: String = "", by: Any? = null, said: (suspend (ByteArray, Polish, Boolean) -> Unit)? = null, into: ((String) -> Unit)? = null) {
        this.name = name
        this.into = into
        this.said = said
        this.by = by
        levels.clear()
        seconds = 0
        listening = recorder.start(app, app.prefs.mic) { level, length ->
            scope.launch {
                levels += level
                if (levels.size > 100) levels.removeAt(0)
                seconds = length
            }
        }
        error = if (listening) "" else "The microphone did not start. Another app may be using it"
        if (!listening) return
        limit = scope.launch {
            delay(Recorder.SECONDS * 1000L)
            finish(send = false)
        }
    }

    /** As `finish`, sent or put into the message box as the settings say. */
    fun done() = finish(app.prefs.sendDictation)

    /** `send`: with nothing else in the message box, the words are sent at once. */
    fun finish(send: Boolean) {
        val pcm = stop() ?: return
        val mode = when (app.prefs.polish) {
            "verbatim" -> Polish.VERBATIM
            "prompt" -> Polish.PROMPT
            "concise" -> Polish.CONCISE
            "custom" -> Polish.CUSTOM
            else -> Polish.CLEAN
        }
        val into = into
        val said = said
        // What was picked before is a part of what is said.
        val key = app.here()?.key
        val first = into == null && said == null && app.core.chat(Detail.MINIMAL)?.threadId == ""
        if (first) firsts++
        val copies = app.copying.filterValues { it == key }.keys.toList()
        val clip = run {
            try {
                if (said != null) return@run said(pcm, mode, send)
                copies.joinAll()
                if (into == null) app.core.dictate(pcm, mode, app.prefs.polishCustom, send)
                else into(app.core.writeDown(pcm, mode, app.prefs.polishCustom))
            } catch (e: CoreException.Failed) {
                error = e.why
            }
        }
        if (first) clip.invokeOnCompletion { scope.launch { firsts-- } }
        if (into != null) aside = clip
    }

    /** Until `work` is done the words are on their way: no other computer can be switched to. */
    fun run(work: suspend () -> Unit): Job {
        val clip = scope.launch(start = CoroutineStart.LAZY) { work() }
        clips += clip
        clip.invokeOnCompletion { clips -= clip }
        clip.start()
        return clip
    }

    /** Throw away what was said and is not written down yet. */
    fun forget() = clips.toList().forEach { it.cancel() }

    /** The place that `into` writes to is gone; words for the message box, or for another screen, still get there. */
    fun leave(its: Any) {
        if (by !== its) return
        if (into != null) stop()
        by = null
        into = null
        aside?.cancel()
        aside = null
    }

    /** Turn the mic off and return what was recorded, if it was on. */
    fun stop(): ByteArray? {
        error = ""
        if (!listening) return null
        listening = false
        limit?.cancel()
        return recorder.stop()
    }
}

/** Asks before the computer downloads its voice, and shows how that goes on. */
@Composable
fun VoiceDialog(app: App, version: Int) {
    val scope = rememberCoroutineScope()
    val voice = remember(version) { app.core.voiceNow() }
    var failed by remember { mutableStateOf("") }
    val close = { app.voiceAsk = false }
    LaunchedEffect(voice) { if (voice == null || voice == Voice.Ready) close() }
    val run = { after: suspend () -> Unit ->
        scope.launch {
            failed = ""
            try {
                after()
            } catch (e: CoreException) {
                failed = why(e)
            }
        }
        Unit
    }
    when (voice) {
        is Voice.Missing -> AlertDialog(
            close,
            title = { Text("Download the English voice?") },
            text = {
                val said = failed.ifEmpty { voice.why }
                Text(
                    "${voice.mb} MB, once, to your computer. About 1 GB of memory there while it reads." +
                        if (said.isEmpty()) "" else "\n\n$said",
                )
            },
            confirmButton = {
                TextButton({
                    run {
                        app.core.downloadVoice()
                        app.voiceFor(true)
                    }
                }) { Text("Download") }
            },
            dismissButton = { TextButton(close) { Text("Not now") } },
        )
        is Voice.Downloading -> AlertDialog(
            close,
            title = { Text("Downloading the voice") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(failed.ifEmpty { "${voice.got} of ${voice.mb} MB" })
                    LinearProgressIndicator({ voice.got.toFloat() / voice.mb.toFloat().coerceAtLeast(1f) }, Modifier.fillMaxWidth())
                }
            },
            confirmButton = { TextButton(close) { Text("Hide") } },
            dismissButton = {
                TextButton({
                    run {
                        app.core.cancelVoice()
                        app.voiceFor(false)
                        close()
                    }
                }) { Text("Cancel") }
            },
        )
        else -> {}
    }
}

/** The microphone as the server's speech model takes it: mono 16 kHz 16-bit. */
class Recorder {
    private var record: AudioRecord? = null
    private val clip = ByteArrayOutputStream()
    private var reader: Thread? = null

    private var audio: AudioManager? = null

    /** `prefer`: "phone", "wired" or "bluetooth" records from that mic when it is connected.
     * `heard`: called ten times a second, with how loud it was and the seconds so far.
     * False when the mic does not start, as when another app holds it. */
    @SuppressLint("MissingPermission") // The caller asks for RECORD_AUDIO first.
    fun start(context: Context, prefer: String, heard: (Float, Int) -> Unit): Boolean {
        val format = AudioFormat.ENCODING_PCM_16BIT
        val size = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, format) * 2
        val rec = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, AudioFormat.CHANNEL_IN_MONO, format, size)
        val manager = context.getSystemService(AudioManager::class.java)
        val wanted = when (prefer) {
            "phone" -> setOf(AudioDeviceInfo.TYPE_BUILTIN_MIC)
            "wired" -> setOf(AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_DEVICE)
            "bluetooth" -> setOf(AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLE_HEADSET)
            else -> emptySet()
        }
        manager.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { it.type in wanted }?.let { device ->
            rec.preferredDevice = device
            // A Bluetooth mic only carries sound while it is the phone's call device.
            if (prefer == "bluetooth" && Build.VERSION.SDK_INT >= 31) {
                manager.availableCommunicationDevices.firstOrNull { it.type in wanted }?.let {
                    manager.mode = AudioManager.MODE_IN_COMMUNICATION
                    manager.setCommunicationDevice(it)
                    audio = manager
                }
            }
        }
        clip.reset()
        record = rec
        // It either throws or only stays off.
        runCatching { rec.startRecording() }
        if (rec.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            close()
            return false
        }
        reader = thread {
            val buffer = ByteArray(2 * RATE / 10)
            while (true) {
                val n = rec.read(buffer, 0, buffer.size)
                if (n <= 0) break
                clip.write(buffer, 0, n)
                heard(loudness(buffer.copyOf(n)), clip.size() / (2 * RATE))
            }
        }
        return true
    }

    /** Stop and return what was recorded. */
    fun stop(): ByteArray {
        record?.stop()
        reader?.join()
        close()
        return clip.toByteArray()
    }

    /** Let go of the mic. */
    private fun close() {
        record?.release()
        record = null
        if (Build.VERSION.SDK_INT >= 31) {
            audio?.clearCommunicationDevice()
            audio?.mode = AudioManager.MODE_NORMAL
        }
        audio = null
    }

    companion object {
        private const val RATE = 16_000

        /** The longest recording, as on the desktop. */
        const val SECONDS = 600
    }
}

private val SPOKEN = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build()

/** Other sound is lower while `read` runs. It runs also if Android refuses that. */
suspend fun ducked(context: Context, read: suspend () -> Unit) {
    val manager = context.getSystemService(AudioManager::class.java)
    val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK).setAudioAttributes(SPOKEN).build()
    manager.requestAudioFocus(focus)
    try {
        read()
    } finally {
        manager.abandonAudioFocusRequest(focus)
    }
}

/** Play speech from the server to its end. Cancelling stops it. */
suspend fun play(audio: Audio) = withContext(Dispatchers.IO) {
    // An emoji or a line has no sound, and Android refuses a track without any.
    if (audio.pcm.isEmpty()) return@withContext
    val format = AudioFormat.Builder()
        .setSampleRate(audio.rate.toInt())
        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
        .build()
    val track = AudioTrack.Builder()
        .setAudioAttributes(SPOKEN)
        .setAudioFormat(format)
        .setTransferMode(AudioTrack.MODE_STATIC)
        .setBufferSizeInBytes(audio.pcm.size)
        .build()
    try {
        track.write(audio.pcm, 0, audio.pcm.size)
        track.play()
        val frames = audio.pcm.size / 2
        while (track.playbackHeadPosition < frames) kotlinx.coroutines.delay(50)
    } finally {
        track.release()
    }
}
