package io.github.priyanshusaini105.paraglide

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import android.util.Base64
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** What the app keeps, all in its private storage: keys and tokens (encrypted), settings and the routines. */
class Store(context: Context) {
    private val prefs = context.getSharedPreferences("paraglide", Context.MODE_PRIVATE)
    private val file = AtomicFile(File(context.filesDir, "routines.json"))

    /** The encryption key never leaves Android's Keystore. */
    private fun lock(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey("openrouter", null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(
                KeyGenParameterSpec.Builder("openrouter", KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).setKeySize(256).build(),
            )
            generateKey()
        }
    }

    /** Kept encrypted. */
    private fun secret(name: String): String? = try {
        prefs.getString(name, null)?.let {
            val b = Base64.decode(it, Base64.NO_WRAP)
            val c = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.DECRYPT_MODE, lock(), GCMParameterSpec(128, b, 0, 12)) }
            String(c.doFinal(b, 12, b.size - 12))
        }
    } catch (_: Exception) {
        null // the Keystore lost its key (a restored phone): ask for it again
    }

    private fun secret(name: String, v: String?) {
        if (v.isNullOrBlank()) return prefs.edit().remove(name).apply()
        val c = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, lock()) }
        prefs.edit().putString(name, Base64.encodeToString(c.iv + c.doFinal(v.trim().toByteArray()), Base64.NO_WRAP)).apply()
    }

    val hasKey get() = prefs.contains("key")

    var key: String?
        get() = secret("key")
        set(v) = secret("key", v)

    /** Connected MCP servers, with their tokens. */
    var servers: List<Connected>
        get() = runCatching { Connected.parse(secret("servers")) }.getOrDefault(emptyList())
        set(v) = secret("servers", if (v.isEmpty()) null else Connected.write(v))

    /** What a computer must know to use this phone. Made once, when that is first switched on. */
    val mcpToken: String
        get() = secret("mcp_token") ?: Base64.encodeToString(ByteArray(24).also(SecureRandom()::nextBytes), Base64.NO_WRAP or Base64.URL_SAFE).also { secret("mcp_token", it) }

    private fun flag(name: String, default: Boolean) = prefs.getBoolean(name, default)
    private fun setFlag(name: String, v: Boolean) = prefs.edit().putBoolean(name, v).apply()

    var stayOn get() = flag("stay_on", true); set(v) = setFlag("stay_on", v)
    var offForPaying get() = flag("off_for_paying", true); set(v) = setFlag("off_for_paying", v)
    var mcp get() = flag("mcp", false); set(v) = setFlag("mcp", v)

    /** It has been switched on in Accessibility before. */
    var wasOn get() = flag("was_on", false); set(v) = setFlag("was_on", v)

    /** Where the bar is: which side, and how far down, from 0 to 1. */
    var barLeft get() = flag("bar_left", false); set(v) = setFlag("bar_left", v)
    var barDown get() = prefs.getFloat("bar_down", 0.45f); set(v) = prefs.edit().putFloat("bar_down", v).apply()

    @get:Synchronized
    val routines: List<Routine>
        get() = if (!file.baseFile.exists()) emptyList() else Routine.parse(file.readFully().decodeToString())

    @Synchronized
    fun change(f: (List<Routine>) -> List<Routine>) {
        val new = Routine.write(f(routines)).toByteArray()
        val out = file.startWrite()
        try {
            out.write(new)
            file.finishWrite(out)
        } catch (e: Exception) {
            file.failWrite(out)
            throw e
        }
    }
}
