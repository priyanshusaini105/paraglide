package io.github.priyanshusaini105.paraglide

import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import java.util.Base64

/** OpenRouter, with the user's own key. Nothing it sends or gets is written to the log. */
class Llm(private val key: () -> String?) {
    @Volatile private var open: HttpURLConnection? = null

    /** End the running call at once (from another thread). */
    fun cancel() {
        val c = open ?: return
        kotlin.concurrent.thread { c.disconnect() } // closing it is network work, which the main thread may not do
    }

    fun chat(model: String, system: String, user: String, jpeg: ByteArray?, retry: Boolean = true): String {
        val k = key() ?: throw IOException("Add your OpenRouter key in Paraglide first.")
        val c = URL("https://openrouter.ai/api/v1/chat/completions").openConnection() as HttpURLConnection
        open = c
        try {
            c.requestMethod = "POST"
            c.connectTimeout = 10_000
            c.readTimeout = 45_000
            c.doOutput = true
            c.setRequestProperty("Authorization", "Bearer $k")
            c.setRequestProperty("Content-Type", "application/json")
            c.outputStream.use { it.write(body(model, system, user, jpeg).toString().toByteArray()) }
            val code = c.responseCode
            if (code == 200) return answer(c.inputStream.bufferedReader().readText())
            if (retry && (code == 429 || code >= 500)) {
                Thread.sleep(1000)
                return chat(model, system, user, jpeg, retry = false)
            }
            throw IOException(
                when (code) {
                    401 -> "OpenRouter refused the key. Check it in Paraglide."
                    402, 403 -> "OpenRouter refused: the key's limit or credit is used up."
                    else -> "OpenRouter answered with error $code."
                },
            )
        } finally {
            c.disconnect()
        }
    }

    companion object {
        fun body(model: String, system: String, user: String, jpeg: ByteArray?): JSONObject {
            val content = JSONArray().put(JSONObject().put("type", "text").put("text", user))
            if (jpeg != null) {
                val url = "data:image/jpeg;base64," + Base64.getEncoder().encodeToString(jpeg)
                content.put(JSONObject().put("type", "image_url").put("image_url", JSONObject().put("url", url)))
            }
            return JSONObject().put("model", model).put("temperature", 0).put("max_tokens", 700)
                .put("reasoning", JSONObject().put("enabled", false)) // speed over deliberation
                .put("messages", JSONArray().put(JSONObject().put("role", "system").put("content", system)).put(JSONObject().put("role", "user").put("content", content)))
        }

        fun answer(json: String): String =
            JSONObject(json).optJSONArray("choices")?.optJSONObject(0)?.optJSONObject("message")?.takeIf { !it.isNull("content") }?.optString("content")
                ?: throw IOException("The model gave no answer.")
    }
}
