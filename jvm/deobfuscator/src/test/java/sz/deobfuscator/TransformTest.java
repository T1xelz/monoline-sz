package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import javax.crypto.Cipher;
import javax.crypto.spec.SecretKeySpec;

import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.LdcInsnNode;

/** narumi with our transformers on a tiny jar shaped like the game's. */
class TransformTest {
    private static final byte[] KEY = {9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 1, 2, 3, 4, 5, 6};

    @TempDir
    Path folder;

    /** The decryptor `D`: ldc "/strings.dat", ldc the cipher, the key literal, putstatic D.table. */
    private static byte[] decryptor() {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_FRAMES);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "D", null, "java/lang/Object", null);
        writer.visitField(Opcodes.ACC_PUBLIC | Opcodes.ACC_STATIC, "table", StringTable.STRING_ARRAY, null, null).visitEnd();

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "<clinit>", "()V", null, null);
        method.visitCode();
        method.visitLdcInsn("/strings.dat");
        method.visitInsn(Opcodes.POP);
        method.visitLdcInsn(StringTable.CIPHER);
        method.visitInsn(Opcodes.POP);
        method.visitIntInsn(Opcodes.BIPUSH, 16);
        method.visitIntInsn(Opcodes.NEWARRAY, Opcodes.T_BYTE);
        for (int index = 0; index < 16; index++) {
            method.visitInsn(Opcodes.DUP);
            method.visitIntInsn(Opcodes.BIPUSH, index);
            method.visitIntInsn(Opcodes.BIPUSH, KEY[index]);
            method.visitInsn(Opcodes.BASTORE);
        }
        method.visitInsn(Opcodes.POP);
        method.visitInsn(Opcodes.ICONST_0);
        method.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/String");
        method.visitFieldInsn(Opcodes.PUTSTATIC, "D", "table", StringTable.STRING_ARRAY);
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    /** `User.name()` returns `D.table[1]`. */
    private static byte[] user() {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_FRAMES);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "User", null, "java/lang/Object", null);

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "name", "()Ljava/lang/String;", null, null);
        method.visitCode();
        method.visitFieldInsn(Opcodes.GETSTATIC, "D", "table", StringTable.STRING_ARRAY);
        method.visitInsn(Opcodes.ICONST_1);
        method.visitInsn(Opcodes.AALOAD);
        method.visitInsn(Opcodes.ARETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    private static byte[] stringsDat(String... strings) throws Exception {
        ByteArrayOutputStream plain = new ByteArrayOutputStream();
        try (DataOutputStream out = new DataOutputStream(plain)) {
            out.writeInt(strings.length);
            for (String text : strings) {
                out.writeUTF(text);
            }
        }

        Cipher cipher = Cipher.getInstance(StringTable.CIPHER);
        cipher.init(Cipher.ENCRYPT_MODE, new SecretKeySpec(KEY, "AES"));
        return cipher.doFinal(plain.toByteArray());
    }

    private Path jar(String file, Map<String, byte[]> entries) throws Exception {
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

    @Test
    void stringReadsBecomeConstants() throws Exception {
        Path input = jar("in.jar", Map.of(
            "D.class", decryptor(),
            "User.class", user(),
            "strings.dat", stringsDat("first", "second")));
        Path output = folder.resolve("out.jar");

        assertEquals(0, Transform.run(input, output, List.of()));

        ClassNode user = new ClassNode();
        Jar.Entry entry = Jar.read(output).entries().stream().filter(e -> e.name().equals("User.class")).findFirst().orElseThrow();
        new ClassReader(entry.data()).accept(user, 0);

        AbstractInsnNode[] code = user.methods.getFirst().instructions.toArray();
        assertTrue(Arrays.stream(code).anyMatch(insn -> insn instanceof LdcInsnNode ldc && "second".equals(ldc.cst)));
        assertFalse(Arrays.stream(code).anyMatch(insn -> insn.getOpcode() == Opcodes.GETSTATIC));
    }

    @Test
    void aJarWithoutStringsDatFails() throws Exception {
        Path input = jar("in.jar", Map.of("D.class", decryptor(), "User.class", user()));
        Path output = folder.resolve("out.jar");

        assertEquals(1, Transform.run(input, output, List.of()));
        assertFalse(Files.exists(output), "no output after a failed run");
    }
}
