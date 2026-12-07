package dev.bunshn.mobile

import android.annotation.SuppressLint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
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

    @SuppressLint("MissingPermission") // The caller asks for RECORD_AUDIO first.
    fun start() {
        val format = AudioFormat.ENCODING_PCM_16BIT
        val size = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, format) * 2
        val rec = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, AudioFormat.CHANNEL_IN_MONO, format, size)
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
