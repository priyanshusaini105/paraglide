package io.github.priyanshusaini105.paraglide

import android.Manifest
import android.animation.ObjectAnimator
import android.animation.PropertyValuesHolder
import android.animation.ValueAnimator
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.TextView

/** Setup one step at a time, then: talk, type, or run a routine. */
class MainActivity : Activity() {
    private lateinit var store: Store
    private var pulse: ObjectAnimator? = null

    private fun <T : View> at(id: Int): T = findViewById(id)
    private fun show(id: Int, on: Boolean) {
        at<View>(id).visibility = if (on) View.VISIBLE else View.GONE
    }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        store = Store(this)
        setContentView(R.layout.main)
        at<View>(R.id.settings).setOnClickListener { startActivity(Intent(this, SettingsActivity::class.java)) }
        at<View>(R.id.speak).setOnClickListener { PhoneService.on?.listen() }
        at<View>(R.id.turn_on).setOnClickListener { turnOn() }
        at<View>(R.id.go).setOnClickListener { send() }
        at<EditText>(R.id.request).setOnEditorActionListener { _, _, _ ->
            send()
            true
        }
        at<View>(R.id.save_routine).setOnClickListener {
            PhoneService.on?.save("")
            refresh()
        }
        val examples = at<LinearLayout>(R.id.examples)
        for (e in resources.getStringArray(R.array.examples)) {
            val b = layoutInflater.inflate(R.layout.example, examples, false) as Button
            b.text = e
            b.setOnClickListener { write(e) }
            examples.addView(b)
        }
    }

    private fun send() {
        val box = at<EditText>(R.id.request)
        if (box.text.isBlank()) return
        val said = box.text.toString()
        box.text.clear()
        PhoneService.on?.heard(said)
    }

    private fun write(s: String) = at<EditText>(R.id.request).run {
        setText(s)
        setSelection(s.length)
        requestFocus()
    }

    private fun turnOn() {
        if (!Switch.on(this)) return startActivity(Switch.settings())
        // This Android may ignore it: then the user has to.
        Handler(Looper.getMainLooper()).postDelayed({ if (PhoneService.on == null && !isFinishing) startActivity(Switch.settings()) }, 2500)
    }

    override fun onResume() {
        super.onResume()
        PhoneService.onStatus = { refresh() }
        refresh()
    }

    override fun onPause() {
        PhoneService.onStatus = null
        super.onPause()
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        // Refused for good: only Android's own page can allow it now.
        if (results.firstOrNull() == PackageManager.PERMISSION_DENIED && !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO)) {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, android.net.Uri.fromParts("package", packageName, null)))
        }
        refresh()
    }

    private fun step(n: Int, title: Int, about: Int, button: Int, go: () -> Unit) {
        at<TextView>(R.id.step).text = getString(R.string.step, n)
        at<TextView>(R.id.step_title).setText(title)
        at<TextView>(R.id.step_about).setText(about)
        at<Button>(R.id.step_do).run {
            setText(button)
            setOnClickListener { go() }
        }
        show(R.id.key, n == 1)
        show(R.id.step_help, n == 3)
    }

    private fun refresh() {
        val phone = PhoneService.on
        val mic = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        val ready = store.hasKey && mic && (phone != null || store.wasOn)
        when {
            !store.hasKey -> step(1, R.string.title_key, R.string.key_about, R.string.save_key) {
                store.key = at<EditText>(R.id.key).text.toString()
                at<EditText>(R.id.key).text.clear()
                refresh()
            }
            !mic -> step(2, R.string.title_mic, R.string.mic_about, R.string.allow_mic) { requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 1) }
            !ready -> step(3, R.string.title_access, R.string.service_about, R.string.open_access) { startActivity(Switch.settings()) }
        }
        show(R.id.setup, !ready)
        show(R.id.off, ready && phone == null)
        show(R.id.home, ready && phone != null)
        show(R.id.composer, ready && phone != null)

        val listening = phone?.listening == true
        val status = phone?.status.orEmpty()
        at<TextView>(R.id.now).text = status.ifEmpty { getString(R.string.tap_to_talk) }
        at<TextView>(R.id.now_about).setText(if (listening) R.string.listening_about else R.string.tap_about)
        show(R.id.now_about, status.isEmpty() || listening)
        at<View>(R.id.speak).contentDescription = getString(if (listening) R.string.mic_stop else R.string.mic)
        breathe(listening)
        show(R.id.save_routine, phone?.canSave == true)
        show(R.id.examples, status.isEmpty() && !listening)
        routines()
    }

    /** The ring around the microphone moves while it listens. */
    private fun breathe(on: Boolean) {
        val halo = at<View>(R.id.halo)
        halo.visibility = if (on) View.VISIBLE else View.INVISIBLE
        if (on == (pulse != null)) return
        pulse?.cancel()
        pulse = if (!on) null else ObjectAnimator.ofPropertyValuesHolder(halo, PropertyValuesHolder.ofFloat(View.SCALE_X, 0.85f, 1.08f), PropertyValuesHolder.ofFloat(View.SCALE_Y, 0.85f, 1.08f)).apply {
            duration = 900
            repeatMode = ValueAnimator.REVERSE
            repeatCount = ValueAnimator.INFINITE
            start()
        }
    }

    private fun routines() {
        val list = at<LinearLayout>(R.id.routines)
        list.removeAllViews()
        val all = runCatching { store.routines }.getOrDefault(emptyList())
        show(R.id.routines_card, all.isNotEmpty())
        for (r in all) {
            val row = layoutInflater.inflate(R.layout.routine, list, false)
            row.findViewById<TextView>(R.id.name).text = getString(R.string.routine, r.name, r.says)
            row.findViewById<Button>(R.id.use).apply { contentDescription = getString(R.string.use_routine, r.name) }.setOnClickListener { write(r.example) }
            row.findViewById<ImageButton>(R.id.delete).apply { contentDescription = getString(R.string.delete_routine, r.name) }.setOnClickListener {
                android.app.AlertDialog.Builder(this).setMessage(getString(R.string.delete_sure, r.name))
                    .setPositiveButton(R.string.delete) { _, _ ->
                        store.change { a -> a.filter { it != r } }
                        refresh()
                    }.setNegativeButton(android.R.string.cancel, null).show()
            }
            list.addView(row)
        }
    }
}
