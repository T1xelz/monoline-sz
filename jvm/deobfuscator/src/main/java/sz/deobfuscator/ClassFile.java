package sz.deobfuscator;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * A strict walk over the raw bytes of a class file: what the structure checks
 * need and what ASM is too lenient to report.
 *
 * Every byte is accounted for (trailing bytes are an error), every constant
 * pool reference must resolve, and every Utf8 entry must be well-formed modified
 * UTF-8, which ASM decodes without complaint.
 */
record ClassFile(
    String name,
    String superName,
    List<String> interfaces,
    Map<String, String> outerOf,
    String enclosing,
    List<Integer> badUtf8) {

    /** The class cannot be read; the message says where. */
    static final class FormatException extends Exception {
        FormatException(String message) {
            super(message);
        }
    }

    static ClassFile parse(byte[] data) throws FormatException {
        try {
            return new Reader(ByteBuffer.wrap(data)).read();
        } catch (RuntimeException e) {
            throw new FormatException(e.toString());
        }
    }

    /** Byte widths of the constant pool entries other than Utf8 (JVM spec, table 4.4-B). */
    private static int width(int tag) throws FormatException {
        return switch (tag) {
            case 7, 8, 16, 19, 20 -> 2;
            case 15 -> 3;
            case 3, 4, 9, 10, 11, 12, 17, 18 -> 4;
            case 5, 6 -> 8;
            default -> throw new FormatException("constant pool tag " + tag);
        };
    }

    /** Well-formed modified UTF-8 (JVM spec 4.4.7): no zero bytes and no 4-byte forms. */
    static boolean isModifiedUtf8(byte[] bytes) {
        int index = 0;
        while (index < bytes.length) {
            int first = bytes[index] & 0xff;

            if (first > 0 && first < 0x80) {
                index += 1;
            } else if ((first & 0xe0) == 0xc0) {
                if (!continues(bytes, index, 1)) {
                    return false;
                }
                index += 2;
            } else if ((first & 0xf0) == 0xe0) {
                if (!continues(bytes, index, 2)) {
                    return false;
                }
                index += 3;
            } else {
                return false;
            }
        }
        return true;
    }

    private static boolean continues(byte[] bytes, int start, int count) {
        for (int offset = 1; offset <= count; offset++) {
            if (start + offset >= bytes.length || (bytes[start + offset] & 0xc0) != 0x80) {
                return false;
            }
        }
        return true;
    }

    private static final class Reader {
        private final ByteBuffer data;
        private final Map<Integer, byte[]> utf8 = new HashMap<>();
        private final Map<Integer, Integer> classes = new HashMap<>();
        private final List<Integer> badUtf8 = new ArrayList<>();

        Reader(ByteBuffer data) {
            this.data = data;
        }

        ClassFile read() throws FormatException {
            if (data.getInt() != 0xcafebabe) {
                throw new FormatException("bad magic");
            }
            data.getInt(); // minor and major version

            readConstantPool();

            data.getShort(); // access flags
            String name = className(unsigned(data.getShort()));
            String superName = className(unsigned(data.getShort()));

            List<String> interfaces = new ArrayList<>();
            int interfaceCount = unsigned(data.getShort());
            for (int index = 0; index < interfaceCount; index++) {
                interfaces.add(className(unsigned(data.getShort())));
            }

            skipMembers(); // fields
            skipMembers(); // methods

            Map<String, String> outerOf = new HashMap<>();
            String enclosing = readClassAttributes(outerOf);

            if (data.hasRemaining()) {
                throw new FormatException(data.remaining() + " trailing bytes");
            }
            return new ClassFile(name, superName, interfaces, outerOf, enclosing, badUtf8);
        }

        private void readConstantPool() throws FormatException {
            int count = unsigned(data.getShort());

            for (int index = 1; index < count; index++) {
                int tag = data.get() & 0xff;

                if (tag == 1) {
                    byte[] value = new byte[unsigned(data.getShort())];
                    data.get(value);
                    utf8.put(index, value);
                    if (!isModifiedUtf8(value)) {
                        badUtf8.add(index);
                    }
                } else {
                    int width = width(tag);
                    if (tag == 7) {
                        classes.put(index, unsigned(data.getShort(data.position())));
                    }
                    data.position(data.position() + width);

                    // Long and Double take two entries.
                    if (tag == 5 || tag == 6) {
                        index++;
                    }
                }
            }
        }

        private void skipMembers() throws FormatException {
            int count = unsigned(data.getShort());

            for (int member = 0; member < count; member++) {
                data.getShort(); // access flags
                utf8Text(unsigned(data.getShort())); // name must resolve
                utf8Text(unsigned(data.getShort())); // descriptor must resolve
                skipAttributes();
            }
        }

        private void skipAttributes() {
            int count = unsigned(data.getShort());
            for (int attribute = 0; attribute < count; attribute++) {
                data.getShort(); // name
                int length = data.getInt();
                data.position(data.position() + length);
            }
        }

        /** Reads InnerClasses into `outerOf`; returns the EnclosingMethod class or null. */
        private String readClassAttributes(Map<String, String> outerOf) throws FormatException {
            String enclosing = null;
            int count = unsigned(data.getShort());

            for (int attribute = 0; attribute < count; attribute++) {
                String kind = utf8Text(unsigned(data.getShort()));
                int length = data.getInt();
                int end = data.position() + length;

                if (kind.equals("InnerClasses")) {
                    int classesCount = unsigned(data.getShort());
                    for (int entry = 0; entry < classesCount; entry++) {
                        int inner = unsigned(data.getShort());
                        int outer = unsigned(data.getShort());
                        data.getInt(); // simple name, access flags
                        if (outer != 0) {
                            outerOf.put(className(inner), className(outer));
                        }
                    }
                } else if (kind.equals("EnclosingMethod")) {
                    enclosing = className(unsigned(data.getShort()));
                }

                data.position(end);
            }

            return enclosing;
        }

        /** Name of a Class entry; null for index 0. */
        private String className(int index) throws FormatException {
            if (index == 0) {
                return null;
            }
            Integer nameIndex = classes.get(index);
            if (nameIndex == null) {
                throw new FormatException("constant pool entry " + index + " is not a Class");
            }
            return utf8Text(nameIndex);
        }

        private String utf8Text(int index) throws FormatException {
            byte[] value = utf8.get(index);
            if (value == null) {
                throw new FormatException("constant pool entry " + index + " is not Utf8");
            }
            return new String(value, StandardCharsets.UTF_8);
        }

        private static int unsigned(short value) {
            return value & 0xffff;
        }
    }
}
