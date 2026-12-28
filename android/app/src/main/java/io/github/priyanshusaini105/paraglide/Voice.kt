package io.github.priyanshusaini105.paraglide

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer

/** One spoken request per press of the microphone, understood on the phone where it can be. Main thread only. */
class Voice(private val context: Context, private val heard: (String) -> Unit, private val status: (String) -> Unit) {
    private var recognizer: SpeechRecognizer? = null

    fun listen() = listen(Build.VERSION.SDK_INT >= 31 && SpeechRecognizer.isOnDeviceRecognitionAvailable(context))

    private fun listen(onDevice: Boolean) {
        cancel()
        if (!onDevice && !SpeechRecognizer.isRecognitionAvailable(context)) return status(context.getString(R.string.no_speech))
        val r = if (onDevice && Build.VERSION.SDK_INT >= 31) SpeechRecognizer.createOnDeviceSpeechRecognizer(context) else SpeechRecognizer.createSpeechRecognizer(context)
        recognizer = r
        r.setRecognitionListener(object : RecognitionListener {
            private fun best(b: Bundle?) = b?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
            override fun onReadyForSpeech(p: Bundle?) = status(context.getString(R.string.listening))
            override fun onPartialResults(p: Bundle?) = best(p).let { if (it.isNotEmpty()) status(it) }
            override fun onResults(p: Bundle?) {
                cancel()
                best(p).let { if (it.isEmpty()) status(context.getString(R.string.not_heard)) else heard(it) }
            }

            override fun onError(error: Int) {
                cancel()
                // The on-phone one may not have this language yet (12, 13): use the phone's usual one.
                if (onDevice && error != SpeechRecognizer.ERROR_NO_MATCH && error != SpeechRecognizer.ERROR_SPEECH_TIMEOUT) return listen(false)
                status(context.getString(if (error == SpeechRecognizer.ERROR_NETWORK || error == SpeechRecognizer.ERROR_NETWORK_TIMEOUT) R.string.speech_offline else R.string.not_heard))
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

    fun cancel() {
        recognizer?.destroy()
        recognizer = null
    }

    fun close() = cancel()
}
