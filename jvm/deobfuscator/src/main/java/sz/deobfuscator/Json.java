package sz.deobfuscator;

import java.util.List;

/** The few JSON pieces the reports need; values are already JSON text. */
final class Json {
    private Json() {
    }

    /** `{"a": 1, ...}` from alternating keys and JSON values. */
    static String object(String... keysAndValues) {
        StringBuilder out = new StringBuilder("{");

        for (int index = 0; index < keysAndValues.length; index += 2) {
            if (index > 0) {
                out.append(", ");
            }
            out.append(string(keysAndValues[index])).append(": ").append(keysAndValues[index + 1]);
        }

        return out.append('}').toString();
    }

    static String array(List<String> values) {
        return "[" + String.join(", ", values) + "]";
    }

    static String string(String text) {
        StringBuilder out = new StringBuilder("\"");

        for (char character : text.toCharArray()) {
            switch (character) {
                case '"' -> out.append("\\\"");
                case '\\' -> out.append("\\\\");
                case '\n' -> out.append("\\n");
                case '\r' -> out.append("\\r");
                case '\t' -> out.append("\\t");
                default -> {
                    if (character < 0x20) {
                        out.append(String.format("\\u%04x", (int) character));
                    } else {
                        out.append(character);
                    }
                }
            }
        }

        return out.append('"').toString();
    }
}
