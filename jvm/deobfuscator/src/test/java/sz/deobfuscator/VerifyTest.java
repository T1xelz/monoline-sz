package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

/** HotSpot linking: good classes link, absent classes are counted, broken classes are problems. */
class VerifyTest {
    @TempDir
    Path folder;

    private static byte[] makeClass(String name, String superName) {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_FRAMES);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, name, null, superName, null);

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_PUBLIC | Opcodes.ACC_STATIC, "answer", "()I", null, null);
        method.visitCode();
        method.visitIntInsn(Opcodes.BIPUSH, 42);
        method.visitInsn(Opcodes.IRETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    /** `static int broken()` that returns a reference: the HotSpot verifier rejects it. */
    private static byte[] makeBroken() {
        ClassWriter writer = new ClassWriter(0);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "Broken", null, "java/lang/Object", null);

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_PUBLIC | Opcodes.ACC_STATIC, "broken", "()I", null, null);
        method.visitCode();
        method.visitInsn(Opcodes.ACONST_NULL);
        method.visitInsn(Opcodes.IRETURN);
        method.visitMaxs(1, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    private Path jar(Map<String, byte[]> entries) throws Exception {
        Path path = folder.resolve("classes.jar");
        try (OutputStream out = Files.newOutputStream(path); ZipOutputStream zip = new ZipOutputStream(out)) {
            for (Map.Entry<String, byte[]> entry : new TreeMap<>(entries).entrySet()) {
                zip.putNextEntry(new ZipEntry(entry.getKey()));
                zip.write(entry.getValue());
                zip.closeEntry();
            }
        }
        return path;
    }

    @Test
    void goodClassesLinkAndDecompile() throws Exception {
        Verify.Result result = Verify.verify(jar(Map.of("A.class", makeClass("A", "java/lang/Object"))), List.of(), 1);

        assertEquals(1, result.linked());
        assertEquals(List.of(), result.problems());
        assertEquals(1, result.decompiled().size());
    }

    @Test
    void classesTheClientDoesNotShipAreCountedNotFailed() throws Exception {
        Verify.Result result = Verify.verify(jar(Map.of("A.class", makeClass("A", "server/Missing"))), List.of(), 0);

        assertEquals(0, result.linked());
        assertEquals(Map.of("server/Missing", 1), result.absent());
        assertEquals(List.of(), result.problems());
    }

    @Test
    void classesTheVerifierRejectsAreProblems() throws Exception {
        Verify.Result result = Verify.verify(jar(Map.of("Broken.class", makeBroken())), List.of(), 0);

        assertEquals(1, result.problems().size());
        assertTrue(result.problems().getFirst().startsWith("hotspot: Broken: VerifyError"), result.problems().toString());
    }
}
