package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

/** Each structure check finds the problem it is for, and nothing on good classes. */
class CheckTest {
    @TempDir
    Path folder;

    /** A class `name extends superName` with an `int run()` that returns the length of "AAAA". */
    private static byte[] makeClass(String name, String superName) {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(Opcodes.V1_6, Opcodes.ACC_PUBLIC, name, null, superName, null);

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_PUBLIC, "run", "()I", null, null);
        method.visitCode();
        method.visitLdcInsn("AAAA");
        method.visitMethodInsn(Opcodes.INVOKEVIRTUAL, "java/lang/String", "length", "()I", false);
        method.visitInsn(Opcodes.IRETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    /** A class that declares `name` an inner class of `outer`. */
    private static byte[] makeNested(String name, String outer) {
        ClassWriter writer = new ClassWriter(0);
        writer.visit(Opcodes.V1_6, Opcodes.ACC_PUBLIC, name, null, "java/lang/Object", null);
        writer.visitInnerClass(name, outer, "Inner", Opcodes.ACC_PUBLIC);
        writer.visitEnd();
        return writer.toByteArray();
    }

    private Path jar(String file, Map<String, byte[]> entries) throws IOException {
        Path path = folder.resolve(file);
        try (OutputStream out = Files.newOutputStream(path); ZipOutputStream zip = new ZipOutputStream(out)) {
            for (Map.Entry<String, byte[]> entry : new TreeMap<>(entries).entrySet()) {
                zip.putNextEntry(new ZipEntry(entry.getKey()));
                zip.write(entry.getValue());
                zip.closeEntry();
            }
        }
        return path;
    }

    private Map<String, List<String>> problems(Map<String, byte[]> base, Map<String, byte[]> variant) throws Exception {
        List<Path> variants = variant == null ? List.of() : List.of(jar("variant.jar", variant));
        return Check.check(jar("base.jar", base), variants).problems();
    }

    @Test
    void goodClassesHaveNoProblems() throws Exception {
        Map<String, List<String>> problems = problems(Map.of("A.class", makeClass("A", "java/lang/Object")), null);

        assertEquals(Map.of(), problems);
    }

    @Test
    void entryNamesMustMatchTheClass() throws Exception {
        Map<String, List<String>> problems = problems(Map.of("B.class", makeClass("A", "java/lang/Object")), null);

        assertEquals(List.of("B.class declares A"), problems.get("base:entry_name"));
    }

    @Test
    void utf8MustBeModifiedUtf8() throws Exception {
        // A zero byte is plain UTF-8 but not modified UTF-8; ASM reads it without complaint.
        byte[] data = makeClass("A", "java/lang/Object");
        int at = indexOf(data, "AAAA".getBytes(StandardCharsets.US_ASCII));
        data[at] = 0;

        Map<String, List<String>> problems = problems(Map.of("A.class", data), null);

        assertTrue(problems.get("base:modified_utf8").getFirst().startsWith("A: CP"), problems.toString());
    }

    @Test
    void inheritanceCyclesAreFound() throws Exception {
        Map<String, List<String>> problems = problems(
            Map.of("A.class", makeClass("A", "B"), "B.class", makeClass("B", "A")), null);

        assertEquals(List.of("A -> B", "B -> A"), problems.get("base:inheritance_cycle"));
    }

    @Test
    void cyclesAppearingOnlyWithAVariantAreFound() throws Exception {
        Map<String, byte[]> base = Map.of("A.class", makeClass("A", "B"), "B.class", makeClass("B", "java/lang/Object"));
        Map<String, byte[]> variant = Map.of("B.class", makeClass("B", "A"));

        Map<String, List<String>> problems = problems(base, variant);

        assertEquals(Set.of("variant0:inheritance_cycle"), problems.keySet());
    }

    @Test
    void nestingCyclesAreFound() throws Exception {
        Map<String, List<String>> problems = problems(
            Map.of("A.class", makeNested("A", "B"), "B.class", makeNested("B", "A")), null);

        assertEquals(List.of("A -> B", "B -> A"), problems.get("base:nesting_cycle"));
    }

    @Test
    void inconsistentStacksAreFound() throws Exception {
        ClassWriter writer = new ClassWriter(0);
        writer.visit(Opcodes.V1_6, Opcodes.ACC_PUBLIC, "A", null, "java/lang/Object", null);
        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "broken", "()V", null, null);
        method.visitCode();
        method.visitInsn(Opcodes.POP); // nothing on the stack
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(1, 0);
        method.visitEnd();
        writer.visitEnd();

        Map<String, List<String>> problems = problems(Map.of("A.class", writer.toByteArray()), null);

        assertTrue(problems.get("base:analyze").getFirst().startsWith("A: broken()V [POP]"), problems.toString());
    }

    @Test
    void cyclesKeepOnlyTheNodesOnTheCycle() {
        Map<String, String> next = Map.of("tail", "a", "a", "b", "b", "a", "free", "end");

        assertEquals(Set.of("a", "b"), Check.cycles(next));
    }

    private static int indexOf(byte[] data, byte[] pattern) {
        for (int start = 0; start + pattern.length <= data.length; start++) {
            boolean match = true;
            for (int offset = 0; offset < pattern.length && match; offset++) {
                match = data[start + offset] == pattern[offset];
            }
            if (match) {
                return start;
            }
        }
        throw new IllegalArgumentException("pattern not found");
    }
}
