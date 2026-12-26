package com.copperlamp.coppergolem.voice

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import okhttp3.ConnectionSpec
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import org.json.JSONObject
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** PCM only exists inside the trusted Android audio and transport implementation. */
internal class VoiceRelay(
    private val config: Config,
    initiallyMuted: Boolean,
    private val onLive: () -> Unit,
    private val onFailure: (String) -> Unit,
) {
    data class Config(val endpoint: HttpUrl, val room: String, val token: String) {
        // Do not expose relay access tokens even if a config object is accidentally logged.
        override fun toString() = "VoiceRelay.Config(redacted)"

        companion object {
            private val roomSyntax = Regex("[A-Za-z0-9._-]{1,128}")
            private val tokenSyntax = Regex("[A-Za-z0-9._~+/-]+={0,8}")

            fun parse(params: JSONObject): Config? {
                val raw = params.opt("endpoint") as? String ?: return null
                val room = params.opt("room") as? String ?: return null
                val token = params.opt("token") as? String ?: return null
                if (raw.length !in 7..2048 || !raw.startsWith("wss://") ||
                    raw.any { it <= ' ' || it >= '\u007f' || it == '\\' || it == '?' || it == '#' }
                ) return null
                val authority = raw.substring(6).substringBefore('/')
                if (authority.isEmpty() || authority.any { it == '@' || it == '%' }) return null
                val endpoint = ("https://" + raw.substring(6)).toHttpUrlOrNull() ?: return null
                if (!roomSyntax.matches(room) || token.length !in 1..4096 || !tokenSyntax.matches(token)) return null
                return Config(endpoint, room, token)
            }
        }
    }

    private val closed = AtomicBoolean(false)
    @Volatile private var joined = false
    private var muted = initiallyMuted
    private val micGate = Object()
    private val speakerQueue = ArrayBlockingQueue<ByteArray>(6)
    private val network = HandlerThread("CopperVoiceRelay").apply { start() }
    private val io = Handler(network.looper)
    @Volatile private var socket: WebSocket? = null
    @Volatile private var capture: Thread? = null
    @Volatile private var playback: Thread? = null

    fun start() {
        io.post {
            if (closed.get()) return@post
            try {
                socket = client.newWebSocket(Request.Builder()
                    .url(config.endpoint)
                    .header("Authorization", "Bearer " + config.token)
                    .header("X-Copper-Voice-Room", config.room)
                    .header("Sec-WebSocket-Protocol", PROTOCOL)
                    .build(), listener)
                if (closed.get()) socket?.cancel()
            } catch (_: RuntimeException) {
                fail("voice_relay_connection_failed")
            }
        }
        io.postDelayed({ if (!joined) fail("voice_relay_timeout") }, 12_000)
    }

    fun setMuted(value: Boolean) {
        synchronized(micGate) {
            muted = value
            micGate.notifyAll()
        }
    }

    fun close() {
        if (!closed.compareAndSet(false, true)) return
        cleanup()
    }

    /** True only after the owning threads have released microphone, playback and socket. */
    fun isReclaimed(): Boolean = closed.get() && synchronized(micGate) {
        capture?.isAlive != true && playback?.isAlive != true && !network.isAlive
    }

    private fun fail(code: String) {
        if (!closed.compareAndSet(false, true)) return
        cleanup()
        onFailure(code)
    }

    private fun cleanup() {
        io.removeCallbacksAndMessages(null)
        // Socket cancellation stays off the main thread, including notification Stop.
        io.post {
            socket?.cancel()
            socket = null
            network.quitSafely()
        }
        synchronized(micGate) { micGate.notifyAll() }
        speakerQueue.clear()
        // Capture reads are nonblocking; playback writes are nonblocking as well.
        capture?.interrupt()
        playback?.interrupt()
    }

    private val listener = object : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            if (response.header("Sec-WebSocket-Protocol") != PROTOCOL) fail("voice_relay_protocol_mismatch")
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            if (closed.get()) return
            if (joined || text.length > 1024) return fail("voice_relay_protocol_mismatch")
            val ack = try { JSONObject(text) } catch (_: Exception) { return fail("voice_relay_protocol_mismatch") }
            if (ack.opt("type") != "joined" || ack.opt("room") != config.room) {
                return fail("voice_relay_join_rejected")
            }
            synchronized(micGate) {
                // Serialize registration with reclamation: no audio thread can be created
                // after the main looper confirms this relay has closed.
                if (closed.get()) return
                socket = webSocket
                joined = true
                playback = audioThread("CopperVoicePlayback", "voice_playback_failed", ::play)
                capture = audioThread("CopperVoiceCapture", "voice_capture_failed", ::record)
            }
            if (!closed.get()) onLive()
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (closed.get()) return
            if (!joined || bytes.size != FRAME_BYTES) return fail("voice_relay_protocol_mismatch")
            val frame = bytes.toByteArray()
            if (!speakerQueue.offer(frame)) {
                speakerQueue.poll()
                speakerQueue.offer(frame)
            }
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) = fail("voice_relay_disconnected")

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            fail(if (response?.code == 401 || response?.code == 403) "voice_relay_join_rejected" else "voice_relay_connection_failed")
        }
    }

    private fun audioThread(name: String, failure: String, body: () -> Unit) = Thread({
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
            if (!closed.get()) body()
        } catch (_: InterruptedException) {
            if (!closed.get()) fail(failure)
        } catch (_: RuntimeException) {
            fail(failure)
        }
    }, name).apply { start() }

    @Suppress("MissingPermission") // Checked at service start and while active; revocation shuts down the relay.
    private fun record() {
        val frame = ByteArray(FRAME_BYTES)
        while (!closed.get()) {
            synchronized(micGate) { while (muted && !closed.get()) micGate.wait() }
            if (closed.get()) break
            val minimum = AudioRecord.getMinBufferSize(SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, PCM)
            check(minimum > 0)
            val record = AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
                .setAudioFormat(audioFormat(AudioFormat.CHANNEL_IN_MONO))
                .setBufferSizeInBytes(maxOf(minimum, FRAME_BYTES * 4))
                .build()
            try {
                if (synchronized(micGate) { !muted && !closed.get() }) {
                    check(record.state == AudioRecord.STATE_INITIALIZED)
                    record.startRecording()
                    check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING)
                }
                var offset = 0
                while (synchronized(micGate) { !muted && !closed.get() && record.recordingState == AudioRecord.RECORDSTATE_RECORDING }) {
                    val count = record.read(frame, offset, FRAME_BYTES - offset, AudioRecord.READ_NON_BLOCKING)
                    check(count >= 0)
                    if (count == 0) {
                        Thread.sleep(4)
                        continue
                    }
                    offset += count
                    if (offset == FRAME_BYTES) {
                        // Mute/stop and enqueue are ordered; already-sent frames cannot be recalled.
                        synchronized(micGate) {
                            if (!muted && !closed.get()) {
                                val ws = socket ?: error("No relay")
                                if (ws.queueSize() < FRAME_BYTES * 8L) check(ws.send(frame.toByteString()))
                            }
                        }
                        offset = 0
                    }
                }
            } finally {
                runCatching { record.stop() }
                record.release()
            }
        }
    }

    private fun play() {
        val minimum = AudioTrack.getMinBufferSize(SAMPLE_RATE, AudioFormat.CHANNEL_OUT_MONO, PCM)
        check(minimum > 0)
        val track = AudioTrack.Builder()
            .setAudioAttributes(AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build())
            .setAudioFormat(audioFormat(AudioFormat.CHANNEL_OUT_MONO))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(maxOf(minimum, FRAME_BYTES * 3))
            .build()
        try {
            check(track.state == AudioTrack.STATE_INITIALIZED)
            track.play()
            while (!closed.get()) {
                val frame = speakerQueue.poll(80, TimeUnit.MILLISECONDS) ?: continue
                var offset = 0
                while (offset < FRAME_BYTES && !closed.get()) {
                    val count = track.write(frame, offset, FRAME_BYTES - offset, AudioTrack.WRITE_NON_BLOCKING)
                    check(count >= 0)
                    offset += count
                    if (count == 0) Thread.sleep(4)
                }
            }
        } finally {
            runCatching { track.pause(); track.flush(); track.stop() }
            track.release()
        }
    }

    companion object {
        const val PROTOCOL = "copper-voice.pcm.v1"
        private const val SAMPLE_RATE = 16_000
        private const val PCM = AudioFormat.ENCODING_PCM_16BIT
        private const val FRAME_BYTES = 640 // 20 ms x 16 kHz x 2 bytes, mono little-endian.

        private fun audioFormat(channel: Int) = AudioFormat.Builder()
            .setSampleRate(SAMPLE_RATE).setChannelMask(channel).setEncoding(PCM).build()

        private val client by lazy {
            OkHttpClient.Builder()
                .connectionSpecs(listOf(ConnectionSpec.MODERN_TLS))
                .followRedirects(false)
                .followSslRedirects(false)
                .retryOnConnectionFailure(false)
                .connectTimeout(8, TimeUnit.SECONDS)
                .pingInterval(15, TimeUnit.SECONDS)
                .build()
        }
    }
}
