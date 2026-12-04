package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

/** One class shown as a javap listing and as Java source. */
class ShowTest {
    @TempDir
    Path folder;

    @Test
    void writesTheListingAndTheSource() throws Exception {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_FRAMES);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "a/Answer", null, "java/lang/Object", null);
        MethodVisitor method = writer.visitMethod(Opcodes.ACC_PUBLIC | Opcodes.ACC_STATIC, "answer", "()I", null, null);
        method.visitCode();
        method.visitIntInsn(Opcodes.BIPUSH, 42);
        method.visitInsn(Opcodes.IRETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();
        writer.visitEnd();
        Path classFile = folder.resolve("Answer.class");
        Files.write(classFile, writer.toByteArray());

        Path out = folder.resolve("out");
        assertEquals(0, Show.run(classFile, out, List.of()));
        assertTrue(Files.readString(out.resolve("Answer.javap.txt")).contains("bipush        42"));
        assertTrue(Files.readString(out.resolve("Answer.java")).contains("return 42;"));
    }
}
