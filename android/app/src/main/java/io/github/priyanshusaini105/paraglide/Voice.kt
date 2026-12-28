package io.github.priyanshusaini105.paraglide

import android.app.KeyguardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer

/**
 * What you say, understood on the phone where it can be. One tap hears one request, or, with [stayOn], every
 * request until the next tap, five quiet minutes or a dark screen. Main thread only.
 */
class Voice(private val context: Context, private val stayOn: () -> Boolean, private val heard: (String) -> Unit, private val status: (String) -> Unit, private val changed: () -> Unit) {
    private companion object {
        const val QUIET_MS = 5 * 60_000L
    }

    private val main = Handler(Looper.getMainLooper())
    private var recognizer: SpeechRecognizer? = null
    private var spoke = 0L
    private var failures = 0

    var on = false
        private set(v) {
            if (field == v) return
            field = v
            changed()
        }

    fun toggle() {
        if (on) return stop(tell = true)
        spoke = SystemClock.elapsedRealtime()
        failures = 0
        on = true
        listen(Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(context))
    }

    fun stop(tell: Boolean = false) {
        main.removeCallbacksAndMessages(null)
        end()
        val was = on
        on = false
        if (was && tell) status(context.getString(R.string.mic_off))
    }

    private fun end() {
        recognizer?.destroy()
        recognizer = null
    }

    /** One request is over. */
    private fun again(onDevice: Boolean, afterMs: Long = 150): Boolean {
        val awake = context.getSystemService(PowerManager::class.java).isInteractive && !context.getSystemService(KeyguardManager::class.java).isKeyguardLocked
        if (!on || !stayOn() || !awake || SystemClock.elapsedRealtime() - spoke > QUIET_MS) return false
        main.postDelayed({ if (on) listen(onDevice) }, afterMs)
        return true
    }

    private fun listen(onDevice: Boolean) {
        end()
        if (!onDevice && !SpeechRecognizer.isRecognitionAvailable(context)) {
            on = false
            return status(context.getString(R.string.no_speech))
        }
        val r = if (onDevice && Build.VERSION.SDK_INT >= 31) SpeechRecognizer.createOnDeviceSpeechRecognizer(context) else SpeechRecognizer.createSpeechRecognizer(context)
        recognizer = r
        r.setRecognitionListener(object : RecognitionListener {
            private fun best(b: Bundle?) = b?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
            override fun onReadyForSpeech(p: Bundle?) = status(context.getString(R.string.listening))
            override fun onPartialResults(p: Bundle?) = best(p).let { if (it.isNotEmpty()) status(it) }
            override fun onResults(p: Bundle?) {
                end()
                failures = 0
                val said = best(p)
                if (said.isNotEmpty()) spoke = SystemClock.elapsedRealtime()
                if (!again(onDevice)) on = false
                if (said.isNotEmpty()) heard(said) else if (!on) status(context.getString(R.string.not_heard))
            }

            override fun onError(error: Int) {
                end()
                val quiet = error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
                // The on-phone one may not have this language yet (12, 13): use the phone's usual one.
                if (onDevice && !quiet && error != SpeechRecognizer.ERROR_RECOGNIZER_BUSY) return listen(false)
                val offline = error == SpeechRecognizer.ERROR_NETWORK || error == SpeechRecognizer.ERROR_NETWORK_TIMEOUT
                if (quiet) failures = 0
                if (!offline && failures++ < 3 && again(onDevice, if (quiet) 150 else 1000)) return
                val kept = stayOn()
                on = false
                status(context.getString(if (offline) R.string.speech_offline else if (kept) R.string.mic_off else R.string.not_heard))
            }

            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(v: Float) {}
            override fun onBufferReceived(b: ByteArray?) {}
            override fun onEndOfSpeech() {}
            override fun onEvent(t: Int, p: Bundle?) {}
        })
        r.startListening(
            Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true).putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, onDevice),
        )
    }
}
