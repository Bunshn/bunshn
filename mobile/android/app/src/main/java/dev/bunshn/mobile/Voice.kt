package dev.bunshn.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Build
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.bunshn_mobile_core.Audio
import java.io.ByteArrayOutputStream
import kotlin.concurrent.thread

/** The microphone as the server's speech model takes it: mono 16 kHz 16-bit. */
class Recorder {
    private var record: AudioRecord? = null
    private val clip = ByteArrayOutputStream()
    private var reader: Thread? = null

    private var audio: AudioManager? = null

    /** `prefer`: "phone", "wired" or "bluetooth" records from that mic when it is connected. */
    @SuppressLint("MissingPermission") // The caller asks for RECORD_AUDIO first.
    fun start(context: Context, prefer: String) {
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
        rec.startRecording()
        record = rec
        reader = thread {
            val buffer = ByteArray(size)
            while (true) {
                val n = rec.read(buffer, 0, size)
                // The server takes five minutes at most.
                if (n <= 0 || clip.size() > RATE * 2 * 300) break
                clip.write(buffer, 0, n)
            }
        }
    }

    /** Stop and return what was recorded. */
    fun stop(): ByteArray {
        record?.stop()
        reader?.join()
        record?.release()
        record = null
        if (Build.VERSION.SDK_INT >= 31) {
            audio?.clearCommunicationDevice()
            audio?.mode = AudioManager.MODE_NORMAL
        }
        audio = null
        return clip.toByteArray()
    }

    private companion object {
        const val RATE = 16_000
    }
}

/** Play speech from the server to its end. Cancelling stops it. */
suspend fun play(audio: Audio) = withContext(Dispatchers.IO) {
    val format = AudioFormat.Builder()
        .setSampleRate(audio.rate.toInt())
        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
        .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
        .build()
    val track = AudioTrack.Builder()
        .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build())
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
