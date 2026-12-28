package io.github.priyanshusaini105.paraglide

// What the model may ask for, what it is shown, and what needs your Yes. No Android here: see CoreTest.

sealed interface Cmd {
    data class Tap(val role: String, val name: String, val nth: Int = 0) : Cmd
    data class Fill(val role: String, val name: String, val text: String, val nth: Int = 0) : Cmd
    /** By their number in the list; [resolve] turns them into names. */
    data class TapN(val n: Int) : Cmd
    data class FillN(val n: Int, val text: String) : Cmd
    /** A place in the picture, for what the list doesn't have. */
    data class Click(val x: Int, val y: Int, val label: String) : Cmd
    data class Scroll(val pages: Int) : Cmd
    data class Press(val key: String) : Cmd
    data class Open(val target: String) : Cmd
    data class Search(val words: String) : Cmd
    data class Wait(val ms: Long) : Cmd
    /** A tool of a connected server: "notes.search", and its arguments in JSON. */
    data class Use(val tool: String, val args: String) : Cmd
    data class Plan(val text: String) : Cmd
    data class Note(val text: String) : Cmd
    data class Done(val text: String) : Cmd
    /** Routines only: from here on the model has to look. */
    data class Look(val goal: String) : Cmd
    data object See : Cmd
}

/** A step that couldn't be done; the message goes back to the model. */
class Failed(message: String) : Exception(message)

val KEYS = listOf("enter", "back", "home", "recents", "notifications")

/** One line, no double quotes, at most [max] characters: how every name is kept, listed and looked up. */
fun tidy(s: CharSequence?, max: Int = 160): String {
    val t = s.toString().takeIf { s != null }.orEmpty().replace('"', '\'').split(Regex("\\s+")).filter { it.isNotEmpty() }.joinToString(" ")
    return if (t.length <= max) t else t.take(max) + "…"
}

fun words(s: String): List<String> = s.lowercase().split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() }

private fun rest(line: String): String {
    val r = line.substringAfter(' ', "").trim()
    val inner = if (r.length >= 2 && r.startsWith('"') && r.endsWith('"')) r.substring(1, r.length - 1) else return r
    return if ('"' in inner) r else inner
}

/** One line of a reply: the command and the model's own RISKY flag. Null: not a command. */
fun parseLine(raw: String): Pair<Cmd, Boolean>? {
    var line = raw.trim().trimStart('-', '*', '`', ' ').trimEnd('`').trim()
    val risky = line.endsWith("risky", ignoreCase = true)
    if (risky) line = line.dropLast(5).trim()
    val w = line.split(Regex("\\s+"))
    val number = w.getOrNull(1)?.trim('[', ']')?.toIntOrNull()
    val quoted = Regex("\"([^\"]*)\"").find(line)?.groupValues?.get(1)
    val cmd: Cmd? = when (w[0].lowercase()) {
        "tap" -> when {
            number != null -> Cmd.TapN(number)
            quoted == null -> w.getOrNull(2)?.trim('[', ']')?.toIntOrNull()?.let { Cmd.TapN(it) }
            else -> Cmd.Tap(w[1].lowercase(), quoted, Regex("\" #(\\d+)$").find(line)?.groupValues?.get(1)?.toInt()?.minus(1)?.coerceAtLeast(0) ?: 0)
        }
        "fill" -> if (number != null) Cmd.FillN(number, rest(line.substringAfter(' ').trim())) else {
            Regex("^fill (\\S+?)(?:#(\\d+))? \"([^\"]*)\" = \"(.*)\"$", RegexOption.IGNORE_CASE).find(line)?.groupValues
                ?.let { (_, role, n, name, text) -> Cmd.Fill(role.lowercase(), name, text, (n.toIntOrNull() ?: 1).minus(1).coerceAtLeast(0)) }
        }
        "click" -> Regex("(\\d+)[ ,]+(\\d+)").find(line.substringBefore('"'))?.groupValues?.let { (_, x, y) -> Cmd.Click(x.toInt(), y.toInt(), quoted.orEmpty()) }
        "scroll" -> when (w.getOrNull(1)?.lowercase()) {
            "down" -> 1
            "up" -> -1
            else -> null
        }?.let { Cmd.Scroll(it * (w.getOrNull(2)?.toIntOrNull() ?: 1).coerceIn(1, 5)) }
        "press" -> w.getOrNull(1)?.trim('"')?.lowercase()?.takeIf { it in KEYS }?.let { Cmd.Press(it) }
        "open" -> rest(line).takeIf { it.isNotBlank() }?.let { Cmd.Open(it) }
        "search" -> rest(line).takeIf { it.isNotBlank() }?.let { Cmd.Search(it) }
        "wait" -> w.getOrNull(1)?.lowercase()?.removeSuffix("ms")?.toLongOrNull()?.let { Cmd.Wait(it.coerceIn(50, 5000)) }
        "use" -> Regex("^use +\"?([^\\s\"{]+)\"? *(\\{.*\\})?$", RegexOption.IGNORE_CASE).find(line)?.groupValues?.let { (_, tool, args) -> Cmd.Use(tool, args.ifEmpty { "{}" }) }
        "plan" -> Cmd.Plan(rest(line))
        "note" -> Cmd.Note(rest(line))
        "done" -> Cmd.Done(rest(line))
        "look" -> Cmd.Look(rest(line))
        "see" -> Cmd.See.takeIf { w.size == 1 }
        else -> null
    }
    return cmd?.let { it to risky }
}

fun stepLine(c: Cmd, risky: Boolean = false): String = when (c) {
    is Cmd.Tap -> "tap ${c.role} \"${c.name}\"" + if (c.nth > 0) " #${c.nth + 1}" else ""
    is Cmd.Fill -> "fill ${c.role}${if (c.nth > 0) "#${c.nth + 1}" else ""} \"${c.name}\" = \"${c.text}\""
    is Cmd.TapN -> "tap ${c.n}"
    is Cmd.FillN -> "fill ${c.n} \"${c.text}\""
    is Cmd.Click -> "click ${c.x} ${c.y} \"${c.label}\""
    is Cmd.Scroll -> "scroll ${if (c.pages > 0) "down" else "up"} ${kotlin.math.abs(c.pages)}"
    is Cmd.Press -> "press ${c.key}"
    is Cmd.Open -> "open \"${c.target}\""
    is Cmd.Search -> "search \"${c.words}\""
    is Cmd.Wait -> "wait ${c.ms}"
    is Cmd.Use -> "use ${c.tool} ${c.args}"
    is Cmd.Plan -> "plan \"${c.text}\""
    is Cmd.Note -> "note \"${c.text}\""
    is Cmd.Done -> "done \"${c.text}\""
    is Cmd.Look -> "look \"${c.goal}\""
    Cmd.See -> "see"
} + if (risky) " RISKY" else ""

/** A node of the accessibility tree, copied out of Android so the reading of it can be tested. */
class Node(
    val cls: String = "",
    val text: String = "",
    val desc: String = "",
    val hint: String = "",
    /** The last part of the view id: "send_button". */
    val id: String = "",
    val clickable: Boolean = false,
    val editable: Boolean = false,
    val password: Boolean = false,
    val link: Boolean = false,
    /** Null: it can't be checked. */
    val checked: Boolean? = null,
    val selected: Boolean = false,
    val enabled: Boolean = true,
    val bounds: Box = Box(0, 0, 0, 0),
    val handle: Any? = null,
    val children: List<Node> = emptyList(),
)

data class Box(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val area get() = (right - left).toLong() * (bottom - top)
    fun has(x: Int, y: Int) = x in left until right && y in top until bottom
}

/** [nth]: which one, of those with the same role and name. */
class Element(val role: String, val name: String, val note: String, val enabled: Boolean, val bounds: Box, val handle: Any?, val nth: Int = 0)

private fun roleOf(n: Node): String? {
    val c = n.cls.substringAfterLast('.')
    return when {
        n.password -> "password"
        n.editable || c == "EditText" -> "field"
        n.link -> "link"
        c == "Switch" || c == "ToggleButton" -> "toggle"
        c == "CheckBox" -> "checkbox"
        c == "RadioButton" -> "radio"
        c == "SeekBar" -> "slider"
        c == "Spinner" -> "dropdown"
        c == "Button" || c == "ImageButton" -> "button"
        n.clickable -> if (n.checked != null) "toggle" else "item"
        else -> null
    }
}

private fun said(n: Node): List<String> = if (n.password) emptyList() else listOf(n.desc.ifBlank { n.text }).filter { it.isNotBlank() } + n.children.flatMap(::said)

class Screen(val window: String = "", val items: List<Element> = emptyList(), val text: List<String> = emptyList()) {
    companion object {
        const val MAX_ITEMS = 120
        const val MAX_TEXT = 3500

        fun of(window: String, root: Node): Screen {
            val items = mutableListOf<Element>()
            val text = mutableListOf<String>()
            val seen = HashMap<String, Int>()
            fun walk(n: Node, told: Boolean) {
                val role = roleOf(n)
                if (role == null) {
                    if (!told) tidy(n.text.ifBlank { n.desc }, 300).takeIf { it.isNotEmpty() && it != text.lastOrNull() }?.let(text::add)
                    n.children.forEach { walk(it, told) }
                    return
                }
                val input = role == "field" || role == "password"
                // An icon without words still has an id: "send_button" is worth knowing, above all for the risk check.
                val name = tidy(
                    if (input) n.hint.ifBlank { n.desc }.ifBlank { n.id.replace('_', ' ') }
                    else said(n).distinct().joinToString(", ").ifBlank { n.hint }.ifBlank { n.id.replace('_', ' ') },
                )
                val note = listOfNotNull(
                    "disabled".takeIf { !n.enabled }, "checked".takeIf { n.checked == true }, "selected".takeIf { n.selected },
                    "holds '${tidy(n.text, 80)}'".takeIf { role == "field" && n.text.isNotBlank() }, "only the user fills this in".takeIf { role == "password" },
                ).joinToString(", ")
                val nth = seen.merge("$role\u0000$name", 1, Int::plus)!! - 1
                items += Element(role, name, note, n.enabled, n.bounds, n.handle, nth)
                n.children.forEach { walk(it, true) }
            }
            walk(root, false)
            return Screen(tidy(window), items, text)
        }
    }

    /** What the model reads. [steps]: what was done so far, to mark what was already opened. */
    fun listing(steps: List<String> = emptyList()): String = buildString {
        append("Window in front: \"$window\"\nElements (use by number):\n")
        items.take(MAX_ITEMS).forEachIndexed { i, e ->
            append("[${i + 1}] ${e.role} \"${tidy(e.name, 90)}\"")
            if (e.note.isNotEmpty()) append(" (${e.note})")
            if (e.name.isNotEmpty() && (e.role == "link" || e.role == "item") && stepLine(Cmd.Tap(e.role, e.name, e.nth)) in steps) append(" (you opened this already)")
            append('\n')
        }
        if (items.size > MAX_ITEMS) append("... and ${items.size - MAX_ITEMS} more\n")
        if (text.isNotEmpty()) append("Text on screen:\n")
        var left = MAX_TEXT
        for (t in text) {
            left -= t.length + 1
            if (left < 0) {
                append("...\n")
                break
            }
            append(t).append('\n')
        }
    }

    /** A line to remember it by, so facts from a page left behind aren't lost. */
    fun gist(): String = if (text.isEmpty() && items.isEmpty()) "" else "(saw \"$window\": ${tidy((text + items.filter { it.role == "item" }.map { it.name }).joinToString(" / "), 300)})"

    /** Enough to work from without a picture. */
    val rich get() = items.size + text.size >= 4

    fun find(role: String, name: String, nth: Int): Element? {
        fun same(e: Element) = e.name.equals(name.trim(), ignoreCase = true)
        val exact = items.filter { it.role == role && same(it) }
        exact.getOrNull(nth)?.let { return it }
        return if (exact.isEmpty() && name.isNotBlank()) items.singleOrNull(::same) else null
    }

    /** What a place in the picture really is: by its label if only one has it, else the smallest element there. */
    fun at(x: Int, y: Int, label: String): Element? =
        items.filter { label.isNotBlank() && it.name.equals(label.trim(), ignoreCase = true) }.singleOrNull() ?: items.filter { it.bounds.has(x, y) }.minByOrNull { it.bounds.area }
}

/** List numbers become names, which still work when the page moves. */
fun resolve(c: Cmd, s: Screen): Cmd {
    fun at(n: Int) = s.items.take(Screen.MAX_ITEMS).getOrNull(n - 1) ?: throw Failed("there is no element $n")
    return when (c) {
        is Cmd.TapN -> at(c.n).let { Cmd.Tap(it.role, it.name, it.nth) }
        is Cmd.FillN -> at(c.n).let { Cmd.Fill(it.role, it.name, c.text, it.nth) }
        else -> c
    }
}

// The desktop's list (src/agent/commands.rs), then what a phone adds.
private val RISKY_WORDS = listOf(
    "send", "delete", "remove", "erase", "move to trash", "pay", "purchase", "buy", "checkout", "place order", "submit", "post", "publish", "transfer",
    "uninstall", "format", "shut down", "shutdown", "reboot", "restart", "password", "sign out", "log out", "close all", "quit",
    "discard", "don't save", "don’t save", "do not save", "without saving", "overwrite", "empty trash",
    "call", "dial", "install", "allow", "grant", "turn off", "power off", "reset", "block", "subscribe", "order now", "donate", "accept", "agree", "share",
)
private val MESSAGING = setOf("chat", "message", "send", "reply", "email", "mail", "dm", "text", "tweet", "post", "comment", "tell", "ping", "sms", "whatsapp")

/** Does this step need your Yes? [c] holds the real name of what is about to be pressed, not the model's word for it. */
fun needsYes(request: String, c: Cmd, flagged: Boolean): Boolean {
    val label = when (c) {
        is Cmd.Tap -> c.name
        is Cmd.Click -> c.label
        else -> ""
    }.lowercase()
    val messaging = words(request).any { it in MESSAGING }
    return flagged || RISKY_WORDS.any { it in label } ||
        // Enter sends in a chat, and so may an icon that doesn't say what it is, or a bare place on the screen.
        messaging && (c == Cmd.Press("enter") || c is Cmd.Click || c is Cmd.Tap && label.isBlank())
}

/** The installed app they mean: the same name, or one that starts with it, or has it. */
fun pickApp(names: List<String>, said: String): Int? {
    val want = words(said).filter { it != "app" }.joinToString(" ").ifEmpty { return null }
    val have = names.map { words(it).joinToString(" ") }
    val squeezed = want.replace(" ", "")
    return have.indexOf(want).takeIf { it >= 0 } ?: have.indexOfFirst { it.replace(" ", "") == squeezed }.takeIf { it >= 0 }
        ?: have.indices.filter { have[it].startsWith(want) }.minByOrNull { have[it].length }
        ?: have.indices.filter { want in have[it] }.minByOrNull { have[it].length }
}

/** A web address to open, always http(s): the model gets no other kind of link. Null: it's an app's name. */
fun webAddress(target: String): String? {
    val t = target.trim()
    return when {
        Regex("https?://\\S+", RegexOption.IGNORE_CASE).matches(t) -> t
        Regex("([\\p{L}\\p{N}-]+\\.)+\\p{L}{2,}(/\\S*)?").matches(t) -> "https://$t"
        else -> null
    }
}

fun saysStop(said: String) = words(said).joinToString(" ") in setOf("stop", "cancel", "stop it", "never mind", "nevermind", "stop that", "please stop")
/** [open]: the microphone stays on, so a "yeah" may be meant for someone else. */
fun saysYes(said: String, open: Boolean = false) = words(said).joinToString(" ") in if (open) setOf("yes do it") else setOf("yes", "yeah", "yep", "do it", "go ahead", "yes do it", "yes please")

private val NOT_FOR_PAYING = setOf("com.whatsapp", "com.whatsapp.w4b", "in.amazon.mShop.android.shopping", "com.flipkart.android", "com.truecaller")
private val BANKING = setOf("bank", "banking", "upi", "bhim", "yono", "imobile", "paytm", "phonepe")

/** An app that pays: Paraglide switches itself off there. [upi]: it takes upi://pay links. Some chat and shop apps do too, but are for more than that. */
fun isPayApp(pkg: String, label: String, upi: Boolean): Boolean = pkg !in NOT_FOR_PAYING && (upi || words(label).any { it in BANKING } || pkg.split('.').any { it in BANKING })
