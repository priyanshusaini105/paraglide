package io.github.priyanshusaini105.paraglide

import org.junit.Assert.*
import org.junit.Test

class RoutinesTest {
    private val trip = Routine.learn(
        "Trip", "Book a Business trip to New York.",
        listOf("open \"Trips\"", "note \"cheap\"", "fill field \"City\" = \"New York\"", "tap radio \"Business\"", "tap button \"Book\" RISKY"),
    )!!

    @Test fun `learns inputs and replays with new ones`() {
        assertEquals("Book a {choice} trip to {city}", trip.says)
        val v = trip.matches("book a Economy trip to San Jose")!!
        assertEquals(listOf("open \"Trips\"", "fill field \"City\" = \"San Jose\"", "tap radio \"Economy\"", "tap button \"Book\" RISKY"), trip.stepsWith(v))
        assertEquals(trip.inputs, trip.matches("trip"))
        assertEquals("Book a Business trip to New York", trip.example)
        assertEquals(listOf(trip), Routine.parse(Routine.write(listOf(trip))))
        assertEquals(1, Routine.with(listOf(trip), trip.copy(name = "Other")).size)
    }

    @Test fun `other requests don't match`() {
        for (s in listOf("book a trip", "cancel a Business trip to Rome", "book a Business trip to Rome and then text Sam", "book a Business trip to")) assertNull(s, trip.matches(s))
    }

    @Test fun `a value can't add steps or inputs`() {
        val v = trip.matches("book a Business trip to {choice} \$1\"")!!
        assertEquals("fill field \"City\" = \"{choice} \$1\"", trip.stepsWith(v)[1])
    }

    @Test fun `hands over where it can't know`() {
        assertEquals(listOf("open \"Shop\"", "look \"buy milk\""), Routine.learn("", "buy milk", listOf("open \"Shop\"", "click 1 2 \"Go\"", "press enter"))!!.steps)
        assertEquals("look \"what is new in News\"", Routine.learn("", "what is new in News", listOf("open \"News\""))!!.steps.last())
        assertNull(Routine.learn("", "press go", listOf("click 1 2 \"Go\"")))
        // The city is also in the address, which isn't filled in: the model has to open that page.
        assertEquals(listOf("search \"{words}\"", "look \"look up {words} please\""), Routine.learn("", "look up New York please", listOf("search \"New York\"", "open \"https://x.example/New-York\""))!!.steps)
    }

    @Test fun `save phrases`() {
        assertEquals("", Routine.saveRequest("Save this."))
        assertEquals("Morning Mail", Routine.saveRequest("save that as Morning Mail"))
        assertEquals("Trip", Routine.saveRequest("Save this as a routine called Trip"))
        assertEquals("", Routine.saveRequest("save this as a routine"))
        assertNull(Routine.saveRequest("save this as report.pdf"))
        assertNull(Routine.saveRequest("save this file"))
    }
}
