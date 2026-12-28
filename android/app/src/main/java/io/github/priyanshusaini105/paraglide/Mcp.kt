package io.github.priyanshusaini105.paraglide

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URI
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Semaphore
import kotlin.concurrent.thread

// The Model Context Protocol over HTTP, both ways: other apps' tools for Paraglide (McpClient), and
// Paraglide for other AI apps (McpServer). Each speaks the 2026-07-28 revision and the ones before it,
// which start with "initialize". No Android here: see McpTest.

private const val MODERN = "2026-07-28"
private val LEGACY = listOf("2025-11-25", "2025-06-18", "2025-03-26")
private const val META = "io.modelcontextprotocol/"
private const val VERSION = "0.4.1"
private const val MAX_BYTES = 4_000_000

private fun obj(vararg p: Pair<String, Any?>) = JSONObject().apply { p.forEach { (k, v) -> put(k, v) } }

/** All of it, but never more than [max] bytes. */
private fun InputStream.readUpTo(max: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val b = ByteArray(8192)
    while (true) {
        val n = read(b)
        if (n < 0) return out.toByteArray()
        out.write(b, 0, n)
        if (out.size() > max) throw IOException("The answer is too long.")
    }
}

// ---- other apps' tools

/** [readOnly]: the server says it changes nothing, so it runs without asking. */
data class McpTool(val name: String, val about: String, val schema: String, val readOnly: Boolean) {
    fun json() = obj("name" to name, "about" to about, "schema" to schema, "readOnly" to readOnly)

    companion object {
        fun parse(o: JSONObject) = McpTool(o.getString("name"), o.optString("about"), o.optString("schema"), o.optBoolean("readOnly"))
    }
}

/** A server the user connected, with the tools it had then. */
data class Connected(val name: String, val url: String, val token: String, val tools: List<McpTool>) {
    companion object {
        fun write(all: List<Connected>): String =
            JSONArray(all.map { c -> obj("name" to c.name, "url" to c.url, "token" to c.token, "tools" to JSONArray(c.tools.map { it.json() })) }).toString()

        fun parse(json: String?): List<Connected> = JSONArray(json ?: "[]").let { a ->
            (0 until a.length()).map { i ->
                val o = a.getJSONObject(i)
                val t = o.getJSONArray("tools")
                Connected(o.getString("name"), o.getString("url"), o.optString("token"), (0 until t.length()).map { McpTool.parse(t.getJSONObject(it)) })
            }
        }

        /** "https://mcp.notion.com/mcp" is "notion". */
        fun nameFor(url: String, taken: List<String>): String {
            val parts = URI(url).host.orEmpty().lowercase().split('.').filter { it !in setOf("www", "mcp", "api", "app") }
            val base = (if (parts.size > 1) parts[parts.size - 2] else parts.firstOrNull()).orEmpty().filter { it.isLetterOrDigit() || it == '-' }.ifEmpty { "server" }
            return if (base !in taken) base else generateSequence(2) { it + 1 }.map { "$base$it" }.first { it !in taken }
        }
    }
}

/** What is wrong with an address, or null. The token goes with every call, so only over https. */
fun badAddress(url: String): String? {
    val u = runCatching { URI(url.trim()) }.getOrNull()
    return when {
        u?.host.isNullOrEmpty() || u?.userInfo != null -> "That is not a web address."
        !u!!.scheme.equals("https", ignoreCase = true) -> "The address must start with https://"
        else -> null
    }
}

class McpClient(private val url: String, private val token: String = "") {
    private class Reply(val status: Int, val body: JSONObject?, val session: String?)

    @Volatile private var open: HttpURLConnection? = null
    private var id = 0

    /** Null: not known yet. Else whether it needs "initialize" first, and what that gave. */
    private var legacy: String? = null
    private var modern = false
    private var session: String? = null

    fun cancel() {
        val c = open ?: return
        thread { c.disconnect() }
    }

    fun tools(): List<McpTool> {
        val all = mutableListOf<McpTool>()
        var cursor: String? = null
        for (page in 0 until 20) {
            val r = ask("tools/list", cursor?.let { obj("cursor" to it) } ?: JSONObject())
            val a = r.optJSONArray("tools") ?: JSONArray()
            for (i in 0 until a.length()) {
                val t = a.getJSONObject(i)
                all += McpTool(t.getString("name"), tidy(t.optString("description"), 300), t.optJSONObject("inputSchema")?.toString().orEmpty(), t.optJSONObject("annotations")?.optBoolean("readOnlyHint") == true)
            }
            cursor = r.optString("nextCursor").ifEmpty { return all }
        }
        return all
    }

    /** The words of the answer. */
    fun call(tool: String, args: JSONObject): String {
        if (!modern && legacy == null) ask("tools/list", JSONObject()) // which protocol: found out with something harmless
        val r = ask("tools/call", obj("name" to tool, "arguments" to args))
        if (r.optString("resultType") == "input_required") throw Failed("it wants more answers than Paraglide can give")
        val c = r.optJSONArray("content") ?: JSONArray()
        val text = (0 until c.length()).mapNotNull { c.optJSONObject(it) }.joinToString("\n") { if (it.optString("type") == "text") it.optString("text") else "(${it.optString("type")})" }
            .ifEmpty { r.optJSONObject("structuredContent")?.toString().orEmpty() }
        if (r.optBoolean("isError")) throw Failed(tidy(text, 300).ifEmpty { "it failed" })
        return text
    }

    private fun ask(method: String, params: JSONObject): JSONObject {
        if (!modern && legacy == null) {
            val r = post(method, params, MODERN)
            r.body?.optJSONObject("result")?.let {
                modern = true
                return it
            }
            initialize()
        }
        var r = post(method, params, legacy ?: MODERN)
        if (r.status == 404 && session != null) { // it forgot us, and did nothing
            initialize()
            r = post(method, params, legacy!!)
        }
        r.body?.optJSONObject("result")?.let { return it }
        throw IOException(r.body?.optJSONObject("error")?.optString("message")?.let { "It answered: ${tidy(it, 200)}" } ?: "It answered with error ${r.status}.")
    }

    private fun initialize() {
        session = null
        legacy = null
        val r = post("initialize", obj("protocolVersion" to LEGACY[0], "capabilities" to JSONObject(), "clientInfo" to obj("name" to "paraglide", "version" to VERSION)), null)
        val got = r.body?.optJSONObject("result") ?: throw IOException("This address doesn't answer as an MCP server (${r.status}).")
        session = r.session
        legacy = got.optString("protocolVersion").ifEmpty { LEGACY[0] }
        post("notifications/initialized", null, legacy)
    }

    /** [params] null: a notification. */
    private fun post(method: String, params: JSONObject?, version: String?): Reply {
        val c = URL(url).openConnection() as HttpURLConnection
        open = c
        try {
            val my = ++id
            val body = obj("jsonrpc" to "2.0", "method" to method)
            if (params != null) body.put("id", my).put("params", params)
            c.requestMethod = "POST"
            c.connectTimeout = 10_000
            c.readTimeout = 60_000
            c.instanceFollowRedirects = false // the token is for this address only
            c.doOutput = true
            c.setRequestProperty("Content-Type", "application/json")
            c.setRequestProperty("Accept", "application/json, text/event-stream")
            if (token.isNotEmpty()) c.setRequestProperty("Authorization", "Bearer $token")
            if (version != null) c.setRequestProperty("MCP-Protocol-Version", version)
            if (version == MODERN) {
                c.setRequestProperty("Mcp-Method", method)
                params?.optString("name")?.takeIf { method == "tools/call" }?.let { c.setRequestProperty("Mcp-Name", it) }
                params?.put("_meta", obj(META + "protocolVersion" to MODERN, META + "clientInfo" to obj("name" to "paraglide", "version" to VERSION), META + "clientCapabilities" to JSONObject()))
            }
            session?.let { c.setRequestProperty("Mcp-Session-Id", it) }
            c.outputStream.use { it.write(body.toString().toByteArray()) }
            val code = c.responseCode
            if (code == 401 || code == 403) throw IOException(if (token.isEmpty()) "It needs an access token." else "It refused the access token.")
            if (params == null) return Reply(code, null, null)
            val from = if (code < 400) c.inputStream else c.errorStream
            val answer = from?.let { if (c.contentType.orEmpty().startsWith("text/event-stream")) events(it, my) else runCatching { JSONObject(it.readUpTo(MAX_BYTES).decodeToString()) }.getOrNull() }
            return Reply(code, answer, c.getHeaderField("Mcp-Session-Id"))
        } finally {
            open = null
            c.disconnect()
        }
    }

    /** The answer to message [id] out of a stream of events. */
    private fun events(from: InputStream, id: Int): JSONObject? {
        val data = StringBuilder()
        from.bufferedReader().useLines { lines ->
            for (l in lines) {
                if (l.startsWith("data:")) data.append(l.substring(5).trim()).append('\n')
                if (data.length > MAX_BYTES) throw IOException("The answer is too long.")
                if (l.isNotEmpty() || data.isEmpty()) continue
                val m = runCatching { JSONObject(data.toString()) }.getOrNull()
                data.clear()
                if (m != null && m.optInt("id") == id && (m.has("result") || m.has("error"))) return m
            }
        }
        return null
    }
}

/** The connected servers' tools, as the agent sees them: "server.tool". */
class Tools(private val servers: List<Connected>) {
    @Volatile private var running: McpClient? = null

    /** What the model reads. ponytail: cut at a length; pick tools by the request once people connect many. */
    val listing: String = buildString {
        for (s in servers) for (t in s.tools) {
            val line = "- ${s.name}.${t.name}: ${t.about} args: ${t.schema.take(700)}\n"
            if (length + line.length > 9000) return@buildString
            append(line)
        }
    }

    private fun find(name: String): Pair<Connected, McpTool>? = servers.firstNotNullOfOrNull { s -> s.tools.firstOrNull { "${s.name}.${it.name}" == name }?.let { s to it } }

    fun readOnly(name: String) = find(name)?.second?.readOnly == true

    fun use(name: String, args: String): String {
        val (s, t) = find(name) ?: throw Failed("there is no tool $name")
        val a = try {
            JSONObject(args.ifBlank { "{}" })
        } catch (_: JSONException) {
            throw Failed("its arguments are not JSON on one line")
        }
        val c = McpClient(s.url, s.token)
        running = c
        try {
            return c.call(t.name, a)
        } catch (e: IOException) {
            throw Failed("${s.name}: ${e.message}")
        } finally {
            running = null
        }
    }

    fun cancel() {
        running?.cancel()
    }
}

// ---- Paraglide for other AI apps

/**
 * One address on this phone only (127.0.0.1), and a token that must come with every call: other apps on the phone
 * can reach the address too. A computer gets there through `adb forward`. [call] gives a tool's content or throws.
 */
class McpServer(private val token: String, private val tools: JSONArray, private val call: (name: String, args: JSONObject) -> JSONArray) {
    class Answer(val status: Int, val body: JSONObject? = null)

    private var socket: ServerSocket? = null
    private val room = Semaphore(8)

    /** The port it got. */
    fun start(port: Int): Int {
        val s = ServerSocket(port, 16, InetAddress.getByName("127.0.0.1"))
        socket = s
        thread(isDaemon = true, name = "mcp") {
            while (!s.isClosed) {
                val c = try {
                    s.accept()
                } catch (_: IOException) {
                    continue // closed: the loop ends
                }
                if (!room.tryAcquire()) c.close() else thread(isDaemon = true) {
                    try {
                        c.use(::serve)
                    } catch (_: Exception) { // the other side went away, or sent something else than HTTP
                    } finally {
                        room.release()
                    }
                }
            }
        }
        return s.localPort
    }

    fun close() {
        socket?.close()
    }

    private fun serve(c: Socket) {
        c.soTimeout = 10_000
        val from = c.getInputStream().buffered()
        fun line(): String {
            val b = StringBuilder()
            while (true) {
                val ch = from.read()
                if (ch < 0 || b.length > 16_000) throw IOException("not HTTP")
                if (ch == '\n'.code) return b.toString().trimEnd('\r')
                b.append(ch.toChar())
            }
        }
        val first = line().split(' ')
        val headers = HashMap<String, String>()
        while (true) {
            val l = line().ifEmpty { break }
            if (headers.size > 100) throw IOException("too many headers")
            headers[l.substringBefore(':').trim().lowercase()] = l.substringAfter(':', "").trim()
        }
        // Who it is comes before what it says: nothing more is read from a stranger.
        val a = refuse(first[0], first.getOrElse(1) { "" }, headers) ?: run {
            val n = headers["content-length"]?.toIntOrNull() ?: -1
            if (n !in 0..1_000_000) Answer(if (n < 0) 411 else 413) else {
                if (headers["expect"].equals("100-continue", ignoreCase = true)) c.getOutputStream().write("HTTP/1.1 100 Continue\r\n\r\n".toByteArray())
                val b = ByteArray(n)
                var at = 0
                while (at < n) at += from.read(b, at, n - at).also { if (it < 0) throw IOException("cut short") }
                answer(headers, b.decodeToString())
            }
        }
        val out = a.body?.toString()?.toByteArray() ?: ByteArray(0)
        c.getOutputStream().run {
            write("HTTP/1.1 ${a.status} ${if (a.status < 300) "OK" else "No"}\r\nContent-Type: application/json\r\nContent-Length: ${out.size}\r\nConnection: close\r\n\r\n".toByteArray())
            write(out)
            flush()
        }
    }

    /** Null: come in. */
    fun refuse(method: String, path: String, headers: Map<String, String>): Answer? = when {
        "origin" in headers -> Answer(403) // a web page: never
        !MessageDigest.isEqual(headers["authorization"].orEmpty().toByteArray(), "Bearer $token".toByteArray()) -> Answer(401)
        path.substringBefore('?') != "/mcp" -> Answer(404)
        method != "POST" -> Answer(405)
        else -> null
    }

    fun answer(headers: Map<String, String>, body: String): Answer {
        val m = try {
            JSONObject(body)
        } catch (_: JSONException) {
            return Answer(400, error(JSONObject.NULL, -32700, "not JSON"))
        }
        val id = m.opt("id") ?: return Answer(202)
        val method = m.optString("method")
        val p = m.optJSONObject("params") ?: JSONObject()
        val asked = p.optJSONObject("_meta")?.optString(META + "protocolVersion").orEmpty()
        val now = asked.isNotEmpty()
        if (now) {
            if (headers["mcp-protocol-version"] != asked || headers["mcp-method"] != method || method == "tools/call" && headers["mcp-name"] != p.optString("name")) {
                return Answer(400, error(id, -32020, "The headers do not match the message"))
            }
            if (asked != MODERN) {
                return Answer(400, error(id, -32022, "Unsupported protocol version").apply { getJSONObject("error").put("data", obj("supported" to JSONArray(listOf(MODERN) + LEGACY), "requested" to asked)) })
            }
        }
        val me = obj("name" to "paraglide-android", "version" to VERSION)
        val result = when (method) {
            "initialize" -> obj("protocolVersion" to p.optString("protocolVersion").let { if (it in LEGACY) it else LEGACY[0] }, "capabilities" to obj("tools" to JSONObject()), "serverInfo" to me)
            "server/discover" -> obj("supportedVersions" to JSONArray(listOf(MODERN) + LEGACY), "capabilities" to obj("tools" to JSONObject()), "_meta" to obj(META + "serverInfo" to me), "ttlMs" to 0, "cacheScope" to "private")
            "ping" -> JSONObject()
            "tools/list" -> obj("tools" to tools).apply { if (now) put("ttlMs", 0).put("cacheScope", "private") }
            "tools/call" -> try {
                obj("content" to call(p.optString("name"), p.optJSONObject("arguments") ?: JSONObject()), "isError" to false)
            } catch (e: Exception) {
                obj("content" to text(e.message ?: e.javaClass.simpleName), "isError" to true)
            }
            else -> return Answer(if (now) 404 else 200, error(id, -32601, "no method $method"))
        }
        if (now) result.put("resultType", "complete")
        return Answer(200, obj("jsonrpc" to "2.0", "id" to id, "result" to result))
    }

    private fun error(id: Any, code: Int, message: String) = obj("jsonrpc" to "2.0", "id" to id, "error" to obj("code" to code, "message" to message))

    companion object {
        const val PORT = 8791

        fun text(s: String): JSONArray = JSONArray().put(obj("type" to "text", "text" to s))

        fun picture(jpegBase64: String): JSONObject = obj("type" to "image", "data" to jpegBase64, "mimeType" to "image/jpeg")

        /** The same tools as the desktop's src/app/mcp.rs. */
        val TOOLS: JSONArray = JSONArray(
            """[
            {"name": "run_task", "description": "Do something on the user's Android phone, said in plain words (\"open the clock and set an alarm for 7\"). It reads the screen, taps and types until it is done, and returns what happened. If it takes long it says so: then call status until it is finished. The user is asked on the phone before risky steps. It can't work in payment and bank apps.", "inputSchema": {"type": "object", "properties": {"task": {"type": "string", "description": "What to do, in full"}}, "required": ["task"]}},
            {"name": "list_routines", "description": "The routines the user saved: tasks that run again quickly, with their inputs.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}},
            {"name": "run_routine", "description": "Run a saved routine by name. Inputs left out use the ones it was saved with.", "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "inputs": {"type": "object", "additionalProperties": {"type": "string"}}}, "required": ["name"]}},
            {"name": "see_screen", "description": "The phone's screen now: its buttons, fields and text, and a picture.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}},
            {"name": "status", "description": "What Paraglide is doing on the phone, or how the last task ended. While it works this waits up to 20 seconds for the end.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}},
            {"name": "stop", "description": "Stop what Paraglide is doing on the phone.", "inputSchema": {"type": "object", "properties": {}}}
            ]""",
        )
    }
}
