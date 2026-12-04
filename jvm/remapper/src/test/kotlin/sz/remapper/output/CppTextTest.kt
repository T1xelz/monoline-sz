package sz.remapper.output

import kotlin.test.Test
import kotlin.test.assertEquals

class CppTextTest {
    @Test
    fun quoteEscapesAndSplitsAfterHexEscapes() {
        assertEquals("nullptr", CppText.quote(null))
        assertEquals("\"a\\\"b\\\\c\"", CppText.quote("a\"b\\c"))
        // 'я' is two UTF-8 bytes; the following 'a' must not join the second hex escape.
        assertEquals("\"\\xd1\\x8f\"\"a\"", CppText.quote("яa"))
    }

    @Test
    fun idsAndNumbersAreValidCpp() {
        assertEquals("Entity_x", CppText.id("Entity.x"))
        assertEquals("chain", CppText.id("@chain"))
        assertEquals("INT64_MIN", CppText.long(Long.MIN_VALUE))
        assertEquals("-5LL", CppText.long(-5))
        assertEquals("INT32_MIN", CppText.int(Int.MIN_VALUE))
    }

    @Test
    fun listStaysInlineUntilItIsTooLong() {
        assertEquals("{1, 2}", CppText.list(listOf("1", "2")))
        val long = List(30) { "item$it" }
        val wrapped = CppText.list(long)
        assertEquals("{\n        item0,\n", wrapped.substring(0, 17))
        assertEquals(",\n    }", wrapped.takeLast(7))
    }
}
