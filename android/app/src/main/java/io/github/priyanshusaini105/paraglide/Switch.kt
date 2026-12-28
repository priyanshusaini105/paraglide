package io.github.priyanshusaini105.paraglide

import android.Manifest
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService

/**
 * Paraglide off and on. Payment apps refuse to work while any app like this has Accessibility, and they are right to:
 * so it is really given up there, not hidden. An app may switch its own service off, but only the user may switch
 * it on, in Settings, unless they allowed it once from a computer ([GRANT]).
 */
object Switch {
    const val GRANT = "adb shell pm grant io.github.priyanshusaini105.paraglide android.permission.WRITE_SECURE_SETTINGS"

    fun oneTap(c: Context) = c.checkSelfPermission(Manifest.permission.WRITE_SECURE_SETTINGS) == PackageManager.PERMISSION_GRANTED

    fun off() = PhoneService.on?.switchOff() ?: Unit

    /** False: the user has to do it in [settings]. */
    fun on(c: Context): Boolean {
        if (!oneTap(c)) return false
        val key = Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
        val me = ComponentName(c, PhoneService::class.java)
        // Every other app's service stays as it is.
        val others = Settings.Secure.getString(c.contentResolver, key).orEmpty().split(':').filter { it.isNotEmpty() && ComponentName.unflattenFromString(it) != me }
        return try {
            Settings.Secure.putString(c.contentResolver, key, (others + me.flattenToString()).joinToString(":")) &&
                Settings.Secure.putInt(c.contentResolver, Settings.Secure.ACCESSIBILITY_ENABLED, 1)
        } catch (_: SecurityException) {
            false
        }
    }

    fun settings() = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
}

/** The same switch in Quick Settings. */
class SwitchTile : TileService() {
    override fun onStartListening() = draw(PhoneService.on != null)

    private fun draw(on: Boolean) {
        val t = qsTile ?: return
        t.state = if (on) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        t.updateTile()
    }

    @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated") // the new one needs Android 14
    override fun onClick() {
        if (PhoneService.on != null) {
            Switch.off()
            return draw(false)
        }
        if (isLocked) return unlockAndRun { onClick() }
        if (Switch.on(this)) return draw(true)
        if (Build.VERSION.SDK_INT >= 34) startActivityAndCollapse(PendingIntent.getActivity(this, 0, Switch.settings(), PendingIntent.FLAG_IMMUTABLE)) else startActivityAndCollapse(Switch.settings())
    }
}
