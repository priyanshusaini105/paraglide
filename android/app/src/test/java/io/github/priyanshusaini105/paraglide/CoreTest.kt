package io.github.priyanshusaini105.paraglide

import org.junit.Assert.*
import org.junit.Test

class CoreTest {
    private val chat = Screen.of(
        "Chat with Sam",
        Node(
            children = listOf(
                Node(cls = "android.widget.TextView", text = "See you at 5"),
                Node(cls = "android.view.ViewGroup", clickable = true, children = listOf(Node(text = "Mum"), Node(text = "Dinner?"), Node(cls = "android.widget.ImageButton", desc = "Call", clickable = true))),
                Node(cls = "android.widget.EditText", editable = true, hint = "Message", text = "hello \"you\""),
                Node(cls = "android.widget.EditText", editable = true, password = true, hint = "PIN", text = "1234"),
                Node(cls = "android.widget.ImageView", clickable = true, id = "send_button"),
                Node(cls = "android.widget.RadioButton", text = "Daily", clickable = true, checked = true),
                Node(cls = "android.widget.Button", text = "Next", clickable = true, bounds = Box(0, 0, 100, 100)),
                Node(cls = "android.widget.Button", text = "Next", clickable = true, enabled = false),
            ),
        ),
    )

    @Test fun `reads the tree`() {
        assertEquals(
            listOf("item|Mum, Dinner?, Call|", "button|Call|", "field|Message|holds 'hello 'you''", "password|PIN|only the user fills this in", "item|send button|", "radio|Daily|checked", "button|Next|", "button|Next|disabled"),
            chat.items.map { "${it.role}|${it.name}|${it.note}" },
        )
        assertEquals(listOf("See you at 5"), chat.text)
        assertFalse("a password never leaves the phone", "1234" in chat.listing())
        assertEquals(1, chat.items.last().nth)
        assertTrue("[7] button \"Next\"\n" in chat.listing())
        assertTrue("(you opened this already)" in chat.listing(listOf("tap item \"Mum, Dinner?, Call\"")))
    }

    @Test fun `finds by name`() {
        assertEquals("disabled", chat.find("button", "next", 1)?.note)
        assertEquals("radio", chat.find("button", "Daily", 0)?.role)
        assertNull("two have it, neither with that role", chat.find("link", "Next", 0))
        assertEquals("Next", chat.at(50, 50, "whatever")?.name)
    }

    @Test fun `steps survive a round trip`() {
        for (s in listOf("tap button \"Next\" #2", "tap item \"Mum\"", "fill field \"Message\" = \"say \"hi\" = ok\"", "fill field#2 \"\" = \"x\"", "scroll down 2", "press enter", "open \"Clock\"", "search \"cheap flights\"", "note \"A: 420\"", "wait 300", "see", "look \"find it\"", "click 10 20 \"Go\"")) {
            val (c, r) = parseLine(s)!!
            assertEquals(s, stepLine(c, r))
            assertEquals("$s RISKY", stepLine(parseLine("$s RISKY")!!.first, true))
        }
        assertEquals(Cmd.TapN(12) to false, parseLine("- tap [12]"))
        assertEquals(Cmd.TapN(12) to false, parseLine("tap button 12"))
        assertEquals(Cmd.FillN(3, "New York") to false, parseLine("fill 3 \"New York\""))
        for (s in listOf("I will tap the button", "press ctrl+l", "scroll sideways", "", "see the list below", "open")) assertNull(s, parseLine(s))
        assertEquals(Cmd.Tap("button", "Next", 1), resolve(Cmd.TapN(8), chat))
        assertThrows(Failed::class.java) { resolve(Cmd.TapN(9), chat) }
        assertThrows(Failed::class.java) { resolve(Cmd.TapN(0), chat) }
    }

    @Test fun `risky steps need a yes`() {
        fun yes(request: String, step: String) = parseLine(step)!!.let { (c, r) -> needsYes(request, c, r) }
        for (s in listOf("tap item \"send button\"", "tap button \"Place order\"", "tap button \"Call\"", "tap button \"Allow\"", "tap button \"Next\" RISKY", "click 1 2 \"Delete\"")) assertTrue(s, yes("do it", s))
        for (s in listOf("tap button \"Next\"", "press enter", "tap item \"\"", "open \"Clock\"")) assertFalse(s, yes("set an alarm", s))
        for (s in listOf("press enter", "tap item \"\"", "click 5 5 \"arrow\"")) assertTrue(s, yes("text Sam that I'm late", s))
    }

    @Test fun `apps and addresses`() {
        val apps = listOf("Google Play Store", "Google", "YouTube Music", "YouTube", "WhatsApp")
        assertEquals("YouTube", apps[pickApp(apps, "you tube")!!])
        assertEquals("Google Play Store", apps[pickApp(apps, "play store")!!])
        assertEquals("WhatsApp", apps[pickApp(apps, "WhatsApp app")!!])
        assertNull(pickApp(apps, "Signal"))
        assertNull(pickApp(apps, "!"))
        assertEquals("https://github.com/a", webAddress("github.com/a"))
        for (s in listOf("tel:112", "intent://x#Intent;end", "file:///sdcard/a", "javascript:alert(1)", "Clock")) assertNull(s, webAddress(s))
    }

    @Test fun `stop and yes`() {
        assertTrue(saysStop("Stop!"))
        assertFalse(saysStop("stop the timer"))
        assertTrue(saysYes("Yes, do it."))
        assertFalse(saysYes("yes but later"))
    }

    @Test fun `asks the model without thinking`() {
        val b = Llm.body("m", "s", "u", byteArrayOf(1))
        assertFalse(b.getJSONObject("reasoning").getBoolean("enabled"))
        assertEquals("data:image/jpeg;base64,AQ==", b.getJSONArray("messages").getJSONObject(1).getJSONArray("content").getJSONObject(1).getJSONObject("image_url").getString("url"))
        assertEquals("tap 1", Llm.answer("""{"choices":[{"message":{"content":"tap 1"}}]}"""))
        assertThrows(java.io.IOException::class.java) { Llm.answer("""{"choices":[{"message":{"content":null}}]}""") }
    }

    @Test fun `tools of connected servers`() {
        val c = Cmd.Use("notes.add", """{"text": "say "hi" {x}"}""")
        assertEquals(c to true, parseLine(stepLine(c, risky = true)))
        assertEquals(Cmd.Use("notes.list", "{}") to false, parseLine("use \"notes.list\""))
        assertNull(parseLine("use"))
    }

    @Test fun `a yes when the microphone stays on must be meant`() {
        assertTrue(saysYes("Yeah"))
        for (s in listOf("yeah", "yes", "do it", "go ahead")) assertFalse(s, saysYes(s, open = true))
        assertTrue(saysYes("Yes, do it.", open = true))
    }

    @Test fun `knows payment apps`() {
        assertTrue(isPayApp("com.phonepe.app", "PhonePe", true))
        assertTrue(isPayApp("com.phonepe.app", "PhonePe", false))
        assertTrue(isPayApp("com.csam.icici.bank.imobile", "iMobile", false))
        assertTrue(isPayApp("com.snapwork.hdfc", "HDFC Bank", false))
        assertFalse(isPayApp("com.whatsapp", "WhatsApp", true))
        assertFalse(isPayApp("com.google.android.deskclock", "Clock", false))
    }
}
