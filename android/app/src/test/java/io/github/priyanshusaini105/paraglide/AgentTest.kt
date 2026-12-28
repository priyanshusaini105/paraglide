package io.github.priyanshusaini105.paraglide

import org.junit.Assert.*
import org.junit.Test

/** The whole loop on a pretend phone, with a pretend model that answers from a script. */
class AgentTest {
    private class Fake(var page: String = "home") : Phone {
        val log = mutableListOf<String>()
        var yes = true
        var onPress: (Element) -> Unit = {}
        var onAsk: () -> Unit = {}
        val pages = mutableMapOf(
            "home" to listOf("Falcon", "Aero", "Terra", "Settings"),
            "Falcon" to listOf("Buy now", "Back", "Reviews", "More"),
            "Aero" to listOf("Sold out", "Back", "Reviews", "More"),
        )

        override fun screen() = Screen.of(page, Node(children = pages[page].orEmpty().map { Node(cls = "x.Button", text = it, clickable = true) } + Node(cls = "x.EditText", editable = true, hint = "City")))
        override fun press(e: Element) {
            log += "press ${e.name}"
            if (e.name in pages) page = e.name
            if (e.name == "Back") page = "home"
            onPress(e)
        }

        override fun fill(e: Element, text: String) { log += "fill ${e.name}=$text" }
        override fun clickAt(x: Int, y: Int) { log += "click $x $y" }
        override fun scroll(pages: Int) { log += "scroll $pages" }
        override fun key(name: String) { log += "key $name" }
        override fun open(target: String) { log += "open $target" }
        override fun search(words: String) { log += "search $words" }
        override fun picture() = Picture(byteArrayOf(1), 100, 200, 2f)
        override fun ask(step: String): Boolean {
            log += "ask $step"
            onAsk()
            return yes
        }

        override fun status(text: String) {}
    }

    private class Script(private vararg val replies: String) {
        val asked = mutableListOf<Pair<String, String>>()
        fun chat(model: String, system: String, user: String, jpeg: ByteArray?): String {
            asked += model to user
            return replies.getOrElse(asked.size - 1) { replies.last() }
        }
    }

    private fun agent(p: Phone, s: Script) = Agent(p, waitMs = 20, chat = s::chat)

    @Test fun `looks again before it believes done`() {
        val p = Fake()
        val s = Script("plan \"open; read\"\ntap 1\ndone \"Opened\"", "note \"Falcon: ok\"\ndone \"It has reviews\"")
        val o = agent(p, s).run("open Falcon")
        assertEquals("done" to "It has reviews", o.how to o.summary)
        assertEquals(listOf("tap button \"Falcon\""), o.steps)
        val second = s.asked[1].second
        for (x in listOf("Your plan: open; read", "(saw \"home\"", "Window in front: \"Falcon\"")) assertTrue("$x in $second", x in second.replace("()", ""))
        assertTrue(s.asked.all { it.first == Agent.PLANNER })
    }

    @Test fun `asks before a risky step, and no means no`() {
        val p = Fake("Falcon").apply { yes = false }
        val o = agent(p, Script("tap 1")).run("get the Falcon")
        assertEquals("refused", o.how)
        assertEquals(listOf("ask tap button \"Buy now\""), p.log)
    }

    @Test fun `a place in the picture is judged by what is there`() {
        val p = object : Phone by Fake("Falcon") {
            val log = mutableListOf<String>()
            override fun screen() = Screen("w", listOf(Element("button", "Buy now", "", true, Box(0, 0, 50, 50), null)))
            override fun ask(step: String) = false.also { log += step }
        }
        assertEquals("refused", agent(p, Script("click 10 10 \"Harmless\"")).run("look around").how)
        assertEquals(listOf("tap button \"Buy now\""), p.log)
    }

    @Test fun `going in circles gets the better model once, then ends`() {
        val s = Script("tap 9")
        val o = agent(Fake(), s).run("x")
        assertEquals("stuck", o.how)
        assertEquals(3 to 3, s.asked.count { it.first == Agent.PLANNER } to s.asked.count { it.first == Agent.SEER })
    }

    @Test fun `a change on the way becomes part of the request`() {
        val p = Fake()
        val s = Script("tap 1\ntap 2", "done \"ok\"")
        val a = agent(p, s)
        p.onPress = { a.change("actually Aero") }
        val o = a.run("open Falcon")
        assertEquals("the rest of the old reply is dropped", listOf("press Falcon"), p.log)
        assertTrue("THE USER INTERRUPTED: \"actually Aero\"" in s.asked[1].second)
        assertEquals("open Falcon -- then they said: actually Aero" to true, o.request to o.changed)
    }

    @Test fun `saying something else at a question skips the step and goes on`() {
        val p = Fake("Falcon").apply { yes = false }
        val a = agent(p, Script("tap 1", "done \"left it\""))
        p.onAsk = { a.change("no, only read the reviews") }
        assertEquals("done", a.run("get the Falcon").how)
        assertFalse("press Buy now" in p.log)
    }

    @Test fun `stop wins, even over a yes`() {
        val p = Fake("Falcon")
        val a = agent(p, Script("tap 1"))
        p.onAsk = { a.stop() }
        assertEquals("stopped", a.run("get the Falcon").how)
        assertFalse("press Buy now" in p.log)
    }

    @Test fun `see brings the picture`() {
        val p = Fake()
        val s = Script("see", "click 10 20 \"map\"", "done \"ok\"")
        agent(p, s).run("look at the map")
        assertEquals(listOf("click 20 40"), p.log)
        assertEquals(Agent.SEER, s.asked[1].first)
    }

    @Test fun `a routine runs without the model`() {
        val p = Fake()
        val s = Script("done \"unused\"")
        val o = agent(p, s).replay("trip to Rome", listOf("fill field \"City\" = \"Rome\"", "tap button \"Falcon\"", "tap button \"Reviews\""))
        assertEquals(listOf("fill City=Rome", "press Falcon", "press Reviews"), p.log)
        assertEquals("done" to 0, o.how to s.asked.size)
        assertFalse(o.handedOver)
    }

    @Test fun `a routine still asks, and hands over where the page changed`() {
        val p = Fake()
        p.pages["Falcon"] = listOf("Order this", "Back", "Reviews", "More")
        val s = Script("tap 1 RISKY", "done \"Ordered\"")
        val o = agent(p, s).replay("get a Falcon", listOf("tap button \"Falcon\"", "tap button \"Buy now\" RISKY"))
        assertEquals(listOf("press Falcon", "ask tap button \"Order this\"", "press Order this"), p.log)
        assertTrue(o.handedOver)
        assertTrue("FAILED tap button \"Buy now\" RISKY" in s.asked[0].second)
        assertEquals(listOf("tap button \"Falcon\"", "tap button \"Order this\" RISKY"), o.steps)
    }

    @Test fun `passwords are never filled in`() {
        val p = object : Phone by Fake() {
            override fun screen() = Screen("w", listOf(Element("password", "PIN", "", true, Box(0, 0, 1, 1), null)))
            override fun fill(e: Element, text: String) = fail("filled a password")
        }
        assertEquals("stuck", agent(p, Script("fill 1 \"1234\"")).run("log in").how)
    }

    @Test fun `asks before a tool that changes something, and reads its answer`() {
        val used = mutableListOf<String>()
        val asked = mutableListOf<String>()
        val p = object : Phone by Fake() {
            override fun tools() = "- notes.search: Finds notes\n- notes.add: Adds one\n"
            override fun readOnly(tool: String) = tool == "notes.search"
            override fun use(tool: String, args: String): String = "found 3".also { used += "$tool $args" }
            override fun ask(step: String): Boolean = false.also { asked += step }
        }
        val s = Script("use notes.search {\"q\": \"rent\"}\ndone \"too early\"", "use notes.add {\"t\": \"x\"}")
        val o = agent(p, s).run("find rent in my notes")
        assertEquals("refused", o.how)
        assertEquals(listOf("notes.search {\"q\": \"rent\"}"), used)
        assertEquals(listOf("use notes.add {\"t\": \"x\"}"), asked)
        assertTrue("IT ANSWERED: found 3" in s.asked[1].second)
    }
}
