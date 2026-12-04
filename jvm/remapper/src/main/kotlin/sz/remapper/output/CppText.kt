package sz.remapper.output

/**
 * Pieces of C++ source shared by the header writers. The style of the result
 * is the project's C++ style (docs/cpp-style.md): no namespaces, every name
 * prefixed (`sz_mappings_`, `sz_game_`).
 */
object CppText {
    /** A mapping key as part of a C++ name: `Entity.x` -> `Entity_x`, `@chain` -> `chain`. */
    fun id(key: String): String = key.removePrefix("@").replace(Regex("[^A-Za-z0-9_]"), "_")

    /** A Kotlin codec op name as the C++ enumerator: `ICONST` -> `iconst`. */
    fun codecOp(name: String): String = name.lowercase()

    fun long(value: Long): String = if (value == Long.MIN_VALUE) "INT64_MIN" else "${value}LL"

    fun int(value: Int): String = if (value == Int.MIN_VALUE) "INT32_MIN" else value.toString()

    /** A C++ string literal of `text` in UTF-8, or `nullptr`. */
    fun quote(text: String?): String = if (text == null) "nullptr" else buildString {
        append('"')
        var afterHexEscape = false
        for (byte in text.toByteArray(Charsets.UTF_8)) {
            val code = byte.toInt() and 0xff
            when {
                code == '"'.code || code == '\\'.code -> {
                    append('\\').append(code.toChar())
                    afterHexEscape = false
                }
                code in 0x20..0x7e -> {
                    // A hex escape would swallow a following hex digit: split the literal.
                    if (afterHexEscape && code.toChar().isLetterOrDigit()) {
                        append("\"\"")
                    }
                    append(code.toChar())
                    afterHexEscape = false
                }
                else -> {
                    append("\\x%02x".format(code))
                    afterHexEscape = true
                }
            }
        }
        append('"')
    }

    /** `{a, b, c}` with every item on its own line when the line would be long. */
    fun list(items: List<String>, indent: String = "    "): String {
        val inline = items.joinToString(", ", "{", "}")
        if (inline.length + indent.length <= 100) {
            return inline
        }
        return items.joinToString(",\n", "{\n", ",\n$indent}") { "$indent    $it" }
    }
}
