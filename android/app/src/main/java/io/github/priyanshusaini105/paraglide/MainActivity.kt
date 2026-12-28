package io.github.priyanshusaini105.paraglide

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import android.provider.Settings
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/** Setup in three steps, a box to type a request in, and the routines. */
class MainActivity : Activity() {
    private lateinit var store: Store

    private fun <T : View> at(id: Int): T = findViewById(id)

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        store = Store(this)
        setContentView(R.layout.main)
        at<Button>(R.id.save_key).setOnClickListener {
            val box = at<EditText>(R.id.key)
            if (box.text.isBlank()) return@setOnClickListener
            store.key = box.text.toString()
            box.text.clear()
            refresh()
        }
        at<Button>(R.id.allow_mic).setOnClickListener { requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), 1) }
        at<Button>(R.id.allow_access).setOnClickListener { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
        at<Button>(R.id.go).setOnClickListener { at<EditText>(R.id.request).let { if (it.text.isNotBlank()) PhoneService.on?.heard(it.text.toString()) } }
        at<Button>(R.id.speak).setOnClickListener { PhoneService.on?.listen() }
        at<Button>(R.id.save_routine).setOnClickListener {
            PhoneService.on?.save("")
            refresh()
        }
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

    private fun refresh() {
        val phone = PhoneService.on
        val mic = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
        fun show(id: Int, on: Boolean) {
            at<View>(id).visibility = if (on) View.VISIBLE else View.GONE
        }
        fun step(title: Int, text: Int, body: Int, done: Boolean) = at<TextView>(title).run {
            setText(getString(if (done) R.string.step_done else R.string.step_todo, getString(text)))
            if (tag != done) show(body, !done) // folds when it's done, and stays as the user left it after that
            tag = done
            setOnClickListener { show(body, !done || !at<View>(body).isShown) }
        }
        step(R.id.step_key, R.string.step_key, R.id.body_key, store.hasKey)
        step(R.id.step_mic, R.string.step_mic, R.id.body_mic, mic)
        step(R.id.step_access, R.string.step_access, R.id.body_access, phone != null)
        show(R.id.allow_mic, !mic)
        // Typing works without the microphone.
        show(R.id.ask_card, phone != null && store.hasKey)
        show(R.id.routines_card, phone != null && store.hasKey)
        at<View>(R.id.save_routine).visibility = if (phone?.canSave == true) View.VISIBLE else View.GONE
        at<TextView>(R.id.now).text = phone?.status.orEmpty()

        val list = at<LinearLayout>(R.id.routines)
        list.removeAllViews()
        val all = runCatching { store.routines }.getOrDefault(emptyList())
        at<View>(R.id.no_routines).visibility = if (all.isEmpty()) View.VISIBLE else View.GONE
        for (r in all) {
            val row = layoutInflater.inflate(R.layout.routine, list, false)
            row.findViewById<TextView>(R.id.name).text = getString(R.string.routine, r.name, r.says)
            row.findViewById<Button>(R.id.use).apply { contentDescription = getString(R.string.use_routine, r.name) }.setOnClickListener {
                at<EditText>(R.id.request).apply {
                    setText(r.example)
                    requestFocus()
                }
            }
            row.findViewById<Button>(R.id.delete).apply { contentDescription = getString(R.string.delete_routine, r.name) }.setOnClickListener {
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
