package io.github.priyanshusaini105.paraglide

import org.json.JSONArray
import org.json.JSONObject

/**
 * A request that worked, saved as steps with inputs and run again without the model. The same idea
 * and file format as the desktop's src/agent/routines.rs.
 */
data class Routine(val name: String, val says: String, val steps: List<String>, val inputs: Map<String, String>) {

    /** Does this run it? Then each input's value, in their words. */
    fun matches(said: String): Map<String, String>? {
        if (words(name) == words(said)) return inputs
        val got = LinkedHashMap<String, String>()
        return got.takeIf { fit(says.split(' '), said.trim().trimEnd('.', '!', '?').split(Regex("\\s+")), got) }
    }

    private fun fit(pattern: List<String>, heard: List<String>, got: MutableMap<String, String>): Boolean {
        val p = pattern.firstOrNull() ?: return heard.isEmpty()
        val slot = Regex("^\\{(\\w+)\\}").find(p)?.groupValues?.get(1)
            ?: return heard.isNotEmpty() && words(heard[0]) == words(p) && fit(pattern.drop(1), heard.drop(1), got)
        val example = words(inputs[slot].orEmpty())
        // A value is about as long as the example: "Rome and then text Sam" is another request.
        for (n in 1..minOf(example.size + 3, heard.size)) {
            val value = heard.take(n).joinToString(" ")
            if (words(value).any { it == "and" || it == "then" } && "and" !in example && "then" !in example) break
            got[slot] = value.trim(',', '"').replace('"', '\'')
            if (fit(pattern.drop(1), heard.drop(n), got)) return true
            got.remove(slot)
        }
        return false
    }

    fun stepsWith(values: Map<String, String>) = steps.map { fillIn(it, values) }

    /** What to say to run it, with its first inputs. */
    val example get() = fillIn(says, inputs)

    fun json(): JSONObject = JSONObject().put("name", name).put("says", says).put("steps", JSONArray(steps))
        .put("inputs", JSONArray(inputs.map { JSONObject().put("name", it.key).put("example", it.value) }))

    companion object {
        /** One pass over the braces, so a value that has braces itself stays as it is. */
        private fun fillIn(s: String, values: Map<String, String>) = Regex("\\{(\\w+)\\}").replace(s) { values[it.groupValues[1]] ?: it.value }

        private val ASK = setOf("what", "whats", "who", "when", "where", "which", "how", "why", "is", "are", "does", "find", "compare", "tell", "summarize", "read", "check", "cheapest", "best", "list", "count", "latest", "show")

        /** Null: nothing in it can be done again without looking. */
        fun learn(name: String, request: String, steps: List<String>): Routine? {
            var says = tidy(request, 1000).trimEnd('.', '!', '?').replace("{", "").replace("}", "")
            val inputs = LinkedHashMap<String, String>()
            val cmds = mutableListOf<Pair<Cmd, Boolean>>()
            var cut = words(says).any { it in ASK } // they want an answer: do the steps, then look
            for (s in steps) {
                val (c, risky) = parseLine(s) ?: continue
                if (c is Cmd.Note || c is Cmd.Plan || c is Cmd.Done || c == Cmd.See) continue
                if (c is Cmd.Click || c is Cmd.Look || c is Cmd.Use) {
                    cut = true
                    break
                }
                cmds += c to risky
            }
            fun slot(label: String, value: String): String {
                inputs.entries.find { it.value.equals(value, true) }?.let { return "{${it.key}}" }
                val v = value.trim()
                val at = if (v.length < 2) null else Regex("(?<![\\p{L}\\p{N}])${Regex.escape(v)}(?![\\p{L}\\p{N}])", RegexOption.IGNORE_CASE).find(says)
                val base = words(label).take(3).joinToString("_").replace(Regex("\\W"), "").ifEmpty { "text" }
                val key = if (base in inputs) "${base}_${inputs.size + 1}" else base
                val after = at?.let { says.replaceRange(it.range, "{$key}") } ?: return value
                // Something fixed has to be left to know it by.
                if (after.split(' ').all { it.startsWith("{") }) return value
                says = after
                inputs[key] = value
                return "{$key}"
            }
            val out = mutableListOf<String>()
            for ((c, risky) in cmds) {
                val made = when (c) {
                    is Cmd.Fill -> c.copy(text = slot(c.name, c.text))
                    is Cmd.Search -> Cmd.Search(slot("words", c.words))
                    is Cmd.Tap -> if (c.role == "radio" || c.role == "item") c.copy(name = slot("choice", c.name)) else c
                    else -> c
                }
                // ponytail: an input inside a web address isn't filled in; the model takes over there instead.
                if (c is Cmd.Open && inputs.values.any { words(it).joinToString("") in words(c.target).joinToString("") }) {
                    cut = true
                    break
                }
                out += stepLine(made, risky)
            }
            if (out.isEmpty()) return null
            if (cut) out += stepLine(Cmd.Look(says))
            return Routine(name.trim().ifEmpty { request.trim() }, says, out, inputs)
        }

        fun parse(json: String): List<Routine> = JSONArray(json).let { a ->
            List(a.length()) { i ->
                val o = a.getJSONObject(i)
                val steps = o.getJSONArray("steps")
                val inputs = o.getJSONArray("inputs")
                Routine(o.getString("name"), o.getString("says"), List(steps.length(), steps::getString), List(inputs.length(), inputs::getJSONObject).associate { it.getString("name") to it.getString("example") })
            }
        }

        fun write(all: List<Routine>): String = JSONArray(all.map { it.json() }).toString(1)

        /** With [r] in it, replacing one with the same name or the same words. */
        fun with(all: List<Routine>, r: Routine) = all.filter { words(it.name) != words(r.name) && words(it.says) != words(r.says) } + r

        /** "Save this" / "save that as Morning mail": the name, empty when there's none. Null: something else. */
        fun saveRequest(said: String): String? =
            Regex("^(?:please )?(?:save|remember) (?:this|that)(?: routine)?(?: as (?:(?:a )?routine(?: (?:called|named) (.+))?|(.+)))?$", RegexOption.IGNORE_CASE)
                .find(said.trim().trimEnd('.', '!', '?'))?.let { m -> m.groupValues[1].ifEmpty { m.groupValues[2] } }?.takeIf { '.' !in it }
    }
}
