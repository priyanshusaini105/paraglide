package io.github.priyanshusaini105.paraglide

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import android.util.Base64
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** What the app keeps, all in its private storage: the OpenRouter key (encrypted) and the routines. */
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

    val hasKey get() = prefs.contains("key")

    var key: String?
        get() = try {
            prefs.getString("key", null)?.let {
                val b = Base64.decode(it, Base64.NO_WRAP)
                val c = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.DECRYPT_MODE, lock(), GCMParameterSpec(128, b, 0, 12)) }
                String(c.doFinal(b, 12, b.size - 12))
            }
        } catch (_: Exception) {
            null // the Keystore lost its key (a restored phone): ask for the OpenRouter key again
        }
        set(v) {
            if (v.isNullOrBlank()) return prefs.edit().remove("key").apply()
            val c = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, lock()) }
            prefs.edit().putString("key", Base64.encodeToString(c.iv + c.doFinal(v.trim().toByteArray()), Base64.NO_WRAP)).apply()
        }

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
