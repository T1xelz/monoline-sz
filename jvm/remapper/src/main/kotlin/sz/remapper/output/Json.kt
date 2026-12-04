package sz.remapper.output

/** Minimal JSON serialiser for maps, lists, strings, numbers, booleans and null. */
object Json {
    fun write(value: Any?, indent: String = "  "): String = StringBuilder().also { write(it, value, indent, "") }.toString()

    private fun write(sb: StringBuilder, value: Any?, step: String, pad: String) {
        when (value) {
            null -> sb.append("null")
            is String -> quote(sb, value)
            is Boolean, is Int, is Long -> sb.append(value.toString())
            is Map<*, *> -> {
                if (value.isEmpty()) { sb.append("{}"); return }
                sb.append("{\n")
                value.entries.forEachIndexed { i, (k, v) ->
                    sb.append(pad).append(step)
                    quote(sb, k.toString())
                    sb.append(": ")
                    write(sb, v, step, pad + step)
                    if (i < value.size - 1) sb.append(',')
                    sb.append('\n')
                }
                sb.append(pad).append('}')
            }
            is Collection<*> -> {
                if (value.isEmpty()) { sb.append("[]"); return }
                val simple = value.all { it == null || it is String || it is Number || it is Boolean }
                if (simple) {
                    sb.append('[')
                    value.forEachIndexed { i, v -> if (i > 0) sb.append(", "); write(sb, v, step, pad) }
                    sb.append(']')
                    return
                }
                sb.append("[\n")
                value.forEachIndexed { i, v ->
                    sb.append(pad).append(step)
                    write(sb, v, step, pad + step)
                    if (i < value.size - 1) sb.append(',')
                    sb.append('\n')
                }
                sb.append(pad).append(']')
            }
            else -> error("Unsupported JSON value ${value::class}")
        }
    }

    private fun quote(sb: StringBuilder, s: String) {
        sb.append('"')
        for (c in s) when (c) {
            '\\' -> sb.append("\\\\")
            '"' -> sb.append("\\\"")
            '\n' -> sb.append("\\n")
            '\r' -> sb.append("\\r")
            '\t' -> sb.append("\\t")
            in '\u0000'..'\u001f' -> sb.append("\\u%04x".format(c.code))
            else -> sb.append(c)
        }
        sb.append('"')
    }
}
