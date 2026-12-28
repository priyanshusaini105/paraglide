package io.github.priyanshusaini105.paraglide

import android.app.Activity
import android.app.StatusBarManager
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ComponentName
import android.graphics.drawable.Icon
import android.os.Build
import android.os.Bundle
import android.os.PersistableBundle
import android.view.View
import android.widget.EditText
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.concurrent.thread

/** Listening, payment apps, MCP both ways, and the key. */
class SettingsActivity : Activity() {
    private lateinit var store: Store

    private fun <T : View> at(id: Int): T = findViewById(id)
    private fun show(id: Int, on: Boolean) {
        at<View>(id).visibility = if (on) View.VISIBLE else View.GONE
    }

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        store = Store(this)
        setContentView(R.layout.settings)
        at<View>(R.id.back).setOnClickListener { finish() }
        toggle(R.id.stay_on, store.stayOn) { store.stayOn = it }
        toggle(R.id.off_for_paying, store.offForPaying) { store.offForPaying = it }
        toggle(R.id.mcp, store.mcp) { store.mcp = it }
        at<TextView>(R.id.grant).text = Switch.GRANT
        show(R.id.add_tile, Build.VERSION.SDK_INT >= 33)
        at<View>(R.id.add_tile).setOnClickListener {
            if (Build.VERSION.SDK_INT >= 33) getSystemService(StatusBarManager::class.java)
                .requestAddTileService(ComponentName(this, SwitchTile::class.java), getString(R.string.app_name), Icon.createWithResource(this, R.drawable.tile), mainExecutor) {}
        }
        at<View>(R.id.server_add).setOnClickListener { connect() }
        at<View>(R.id.mcp_copy).setOnClickListener {
            val clip = ClipData.newPlainText(getString(R.string.mcp), commands())
            clip.description.extras = PersistableBundle().apply { putBoolean(if (Build.VERSION.SDK_INT >= 33) ClipDescription.EXTRA_IS_SENSITIVE else "android.content.extra.IS_SENSITIVE", true) }
            getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
        }
        at<View>(R.id.save_key).setOnClickListener {
            val box = at<EditText>(R.id.key)
            if (box.text.isBlank()) return@setOnClickListener
            store.key = box.text.toString()
            box.text.clear()
            at<TextView>(R.id.key_state).setText(R.string.key_saved)
        }
    }

    override fun onResume() {
        super.onResume()
        refresh()
    }

    private fun toggle(id: Int, now: Boolean, set: (Boolean) -> Unit) = at<android.widget.Switch>(id).run {
        isChecked = now
        setOnCheckedChangeListener { _, on ->
            set(on)
            PhoneService.on?.settingsChanged()
            refresh()
        }
    }

    private fun commands() = "adb forward tcp:${McpServer.PORT} tcp:${McpServer.PORT}\n" +
        "claude mcp add --transport http phone http://127.0.0.1:${McpServer.PORT}/mcp --header \"Authorization: Bearer ${store.mcpToken}\""

    private fun refresh() {
        show(R.id.one_tap, !Switch.oneTap(this))
        show(R.id.mcp_how, store.mcp)
        if (store.mcp) at<TextView>(R.id.mcp_code).text = commands()
        val list = at<LinearLayout>(R.id.servers)
        list.removeAllViews()
        for (s in store.servers) {
            val row = layoutInflater.inflate(R.layout.routine, list, false)
            row.findViewById<TextView>(R.id.name).text = getString(R.string.server_row, s.name, s.tools.size)
            row.findViewById<View>(R.id.use).visibility = View.GONE
            row.findViewById<ImageButton>(R.id.delete).apply { contentDescription = getString(R.string.server_remove, s.name) }.setOnClickListener {
                store.servers = store.servers.filter { it != s }
                PhoneService.on?.settingsChanged()
                refresh()
            }
            list.addView(row)
        }
    }

    private fun connect() {
        val url = at<EditText>(R.id.server_url).text.toString().trim()
        val token = at<EditText>(R.id.server_token).text.toString().trim().removePrefix("Bearer ")
        val state = at<TextView>(R.id.server_state)
        badAddress(url)?.let {
            state.text = it
            return
        }
        state.setText(R.string.server_checking)
        at<View>(R.id.server_add).isEnabled = false
        thread {
            val got = runCatching { McpClient(url, token).tools() }
            runOnUiThread {
                at<View>(R.id.server_add).isEnabled = true
                got.onSuccess { tools ->
                    val others = store.servers.filter { it.url != url }
                    val s = Connected(Connected.nameFor(url, others.map { it.name }), url, token, tools)
                    store.servers = others + s
                    PhoneService.on?.settingsChanged()
                    at<EditText>(R.id.server_url).text.clear()
                    at<EditText>(R.id.server_token).text.clear()
                    state.text = getString(R.string.server_added, s.name, tools.size)
                    refresh()
                }.onFailure { state.text = it.message ?: it.javaClass.simpleName }
            }
        }
    }
}
