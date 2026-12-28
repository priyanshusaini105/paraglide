package io.github.priyanshusaini105.paraglide

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.net.ServerSocket
import kotlin.concurrent.thread

class McpTest {
    private val tools = JSONArray("""[{"name":"echo","description":"Says it back","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},{"name":"wipe","inputSchema":{"type":"object"}}]""")
    private fun server(token: String = "t0ken") = McpServer(token, tools) { name, args -> if (name == "echo") McpServer.text("you said ${args.getString("text")}") else throw Failed("no") }

    @Test fun `client and server understand each other`() {
        val s = server()
        val url = "http://127.0.0.1:${s.start(0)}/mcp"
        try {
            val c = McpClient(url, "t0ken")
            assertEquals(listOf("echo" to true, "wipe" to false), c.tools().map { it.name to it.readOnly })
            assertEquals("you said hi é", c.call("echo", JSONObject().put("text", "hi é")))
            assertThrows(Failed::class.java) { McpClient(url, "t0ken").call("wipe", JSONObject()) }
            assertTrue(assertThrows(java.io.IOException::class.java) { McpClient(url, "wrong").tools() }.message!!.contains("refused"))
            assertTrue(assertThrows(java.io.IOException::class.java) { McpClient(url).tools() }.message!!.contains("needs"))
        } finally {
            s.close()
        }
    }

    @Test fun `strangers and web pages stay out`() {
        val s = server()
        val ok = mapOf("authorization" to "Bearer t0ken")
        assertNull(s.refuse("POST", "/mcp", ok))
        assertEquals(403, s.refuse("POST", "/mcp", ok + ("origin" to "https://evil.example"))?.status)
        for (a in listOf("", "Bearer", "Bearer ", "Bearer t0ke", "Bearer t0kenn", "t0ken")) assertEquals(a, 401, s.refuse("POST", "/mcp", mapOf("authorization" to a))?.status)
        assertEquals(401, s.refuse("POST", "/mcp", emptyMap())?.status)
        assertEquals(405, s.refuse("GET", "/mcp", ok)?.status)
        assertEquals(404, s.refuse("POST", "/", ok)?.status)
    }

    @Test fun `answers old clients and new ones`() {
        val s = server()
        fun ask(body: String, vararg h: Pair<String, String>) = s.answer(mapOf(*h), body)
        val old = ask("""{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}""").body!!.getJSONObject("result")
        assertEquals("2025-06-18", old.getString("protocolVersion"))
        assertEquals(202, ask("""{"jsonrpc":"2.0","method":"notifications/initialized"}""").status)
        assertEquals(400, ask("{").status)
        val meta = """"_meta":{"io.modelcontextprotocol/protocolVersion":"%s"}"""
        val list = """{"jsonrpc":"2.0","id":"a","method":"tools/list","params":{${meta.format("2026-07-28")}}}"""
        val new = ask(list, "mcp-protocol-version" to "2026-07-28", "mcp-method" to "tools/list")
        assertEquals("complete", new.body!!.getJSONObject("result").getString("resultType"))
        assertEquals(-32020, ask(list, "mcp-protocol-version" to "2026-07-28", "mcp-method" to "tools/call").body!!.getJSONObject("error").getInt("code"))
        val later = ask("""{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{${meta.format("2030-01-01")}}}""", "mcp-protocol-version" to "2030-01-01", "mcp-method" to "tools/list")
        assertEquals(-32022, later.body!!.getJSONObject("error").getInt("code"))
    }

    /** A server from before July 2026: refuses what comes before "initialize", has sessions, and answers in events. */
    @Test fun `talks to an older server`() {
        val seen = mutableListOf<String>()
        val s = ServerSocket(0)
        thread(isDaemon = true) {
            while (true) {
                val c = runCatching { s.accept() }.getOrNull() ?: break
                c.use {
                    val r = it.getInputStream().bufferedReader()
                    r.readLine()
                    val h = generateSequence { r.readLine().ifEmpty { null } }.associate { l -> l.substringBefore(':').lowercase() to l.substringAfter(':').trim() }
                    val b = CharArray(h["content-length"]!!.toInt()).also { a -> var n = 0; while (n < a.size) n += r.read(a, n, a.size - n) }.concatToString()
                    val m = JSONObject(b)
                    seen += m.getString("method") + (h["mcp-session-id"]?.let { x -> " $x" } ?: "")
                    fun send(status: String, type: String, body: String, more: String = "") = it.getOutputStream().write("HTTP/1.1 $status\r\nContent-Type: $type\r\n${more}Content-Length: ${body.length}\r\nConnection: close\r\n\r\n$body".toByteArray())
                    fun event(result: String) = send("200 OK", "text/event-stream", ": hi\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":${m.opt("id")},\"result\":$result}\n\n")
                    when {
                        m.getString("method") == "initialize" -> send("200 OK", "application/json", """{"jsonrpc":"2.0","id":${m.get("id")},"result":{"protocolVersion":"2025-06-18"}}""", "Mcp-Session-Id: s1\r\n")
                        h["mcp-session-id"] != "s1" -> send("400 Bad Request", "text/plain", "no session")
                        !m.has("id") -> send("202 Accepted", "text/plain", "")
                        m.getString("method") == "tools/list" -> event("""{"tools":[{"name":"a"}]}""")
                        else -> event("""{"content":[{"type":"text","text":"fine"},{"type":"image"}]}""")
                    }
                }
            }
        }
        s.use {
            val c = McpClient("http://127.0.0.1:${s.localPort}/mcp")
            assertEquals("fine\n(image)", c.call("a", JSONObject()))
            assertEquals(listOf("tools/list", "initialize", "notifications/initialized s1", "tools/list s1", "tools/call s1"), seen)
        }
    }

    @Test fun `keeps and names connected servers`() {
        val c = Connected("notion", "https://mcp.notion.com/mcp", "t", listOf(McpTool("search", "Finds pages", "{}", true)))
        assertEquals(listOf(c), Connected.parse(Connected.write(listOf(c))))
        assertEquals("notion", Connected.nameFor(c.url, emptyList()))
        assertEquals("notion2", Connected.nameFor(c.url, listOf("notion")))
        assertNull(badAddress("https://mcp.notion.com/mcp"))
        for (u in listOf("http://mcp.notion.com/mcp", "notion", "https://", "https://me:pw@x.com", "file:///etc")) assertNotNull(u, badAddress(u))
        val t = Tools(listOf(c))
        assertTrue(t.readOnly("notion.search"))
        assertFalse(t.readOnly("notion.delete"))
        assertTrue(t.listing.startsWith("- notion.search: Finds pages"))
        assertThrows(Failed::class.java) { t.use("notion.search", "{oops") }
    }

}
