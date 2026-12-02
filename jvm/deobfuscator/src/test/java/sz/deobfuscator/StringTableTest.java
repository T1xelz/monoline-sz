package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.util.List;

import javax.crypto.Cipher;
import javax.crypto.spec.SecretKeySpec;

import org.junit.jupiter.api.Test;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.MethodNode;

/** The string table on classes shaped like the game's decryptor and its readers. */
class StringTableTest {
    private static final byte[] KEY = {7, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15};

    /** A decryptor: ldc "/strings.dat", ldc the cipher, the key literal, putstatic its String[] field. */
    private static ClassNode decryptor(String name, byte[] key) {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, name, null, "java/lang/Object", null);
        writer.visitField(Opcodes.ACC_STATIC, "table", StringTable.STRING_ARRAY, null, null).visitEnd();

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "<clinit>", "()V", null, null);
        method.visitCode();
        method.visitLdcInsn("/strings.dat");
        method.visitInsn(Opcodes.POP);
        method.visitLdcInsn(StringTable.CIPHER);
        method.visitInsn(Opcodes.POP);

        // The key written backwards, as an obfuscator may: the order of the stores does not matter.
        method.visitIntInsn(Opcodes.BIPUSH, 16);
        method.visitIntInsn(Opcodes.NEWARRAY, Opcodes.T_BYTE);
        for (int index = 15; index >= 0; index--) {
            method.visitInsn(Opcodes.DUP);
            method.visitIntInsn(Opcodes.BIPUSH, index);
            method.visitIntInsn(Opcodes.BIPUSH, key[index]);
            method.visitInsn(Opcodes.BASTORE);
        }
        method.visitInsn(Opcodes.POP);

        method.visitInsn(Opcodes.ICONST_0);
        method.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/String");
        method.visitFieldInsn(Opcodes.PUTSTATIC, name, "table", StringTable.STRING_ARRAY);
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return node(writer.toByteArray());
    }

    private static ClassNode node(byte[] data) {
        ClassNode node = new ClassNode();
        new ClassReader(data).accept(node, 0);
        return node;
    }

    @Test
    void theDecryptorIsFoundWithItsKeyAndField() {
        StringTable.Decryptor found = StringTable.inspect(decryptor("D", KEY));

        assertNotNull(found);
        assertEquals("D.table", found.toString());
        assertArrayEquals(KEY, found.key());
    }

    @Test
    void otherClassesAreNotDecryptors() {
        ClassWriter writer = new ClassWriter(0);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "Plain", null, "java/lang/Object", null);
        writer.visitEnd();

        assertNull(StringTable.inspect(node(writer.toByteArray())));
    }

    @Test
    void exactlyOneDecryptorIsRequired() {
        List<ClassNode> two = List.of(decryptor("A", KEY), decryptor("B", KEY));

        assertThrows(IllegalStateException.class, () -> StringTable.find(two, List.of()));
        assertThrows(IllegalStateException.class, () -> StringTable.find(List.of(), List.of()));
    }

    @Test
    void stringsDatDecryptsToItsStrings() throws Exception {
        ByteArrayOutputStream plain = new ByteArrayOutputStream();
        try (DataOutputStream out = new DataOutputStream(plain)) {
            out.writeInt(2);
            out.writeUTF("hello");
            out.writeUTF("мир");
        }

        Cipher cipher = Cipher.getInstance(StringTable.CIPHER);
        cipher.init(Cipher.ENCRYPT_MODE, new SecretKeySpec(KEY, "AES"));

        String[] strings = StringTable.decrypt(cipher.doFinal(plain.toByteArray()), KEY);

        assertArrayEquals(new String[] {"hello", "мир"}, strings);
    }

    @Test
    void constantIndexReadsAreCountedWithTheirOwner() {
        // getstatic D.table; iconst_1; aaload  — and the same field name on another owner, which is not a read.
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(Opcodes.V1_8, Opcodes.ACC_PUBLIC, "User", null, "java/lang/Object", null);
        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "use", "()V", null, null);
        method.visitCode();
        method.visitFieldInsn(Opcodes.GETSTATIC, "D", "table", StringTable.STRING_ARRAY);
        method.visitInsn(Opcodes.ICONST_1);
        method.visitInsn(Opcodes.AALOAD);
        method.visitInsn(Opcodes.POP);
        method.visitFieldInsn(Opcodes.GETSTATIC, "Other", "table", StringTable.STRING_ARRAY);
        method.visitInsn(Opcodes.ICONST_1);
        method.visitInsn(Opcodes.AALOAD);
        method.visitInsn(Opcodes.POP);
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();
        writer.visitEnd();

        ClassNode user = node(writer.toByteArray());
        StringTable.Decryptor decryptor = new StringTable.Decryptor("D", "table", KEY);

        assertEquals(new StringTable.Reads(1, 1), StringTable.count(user, decryptor));

        MethodNode use = user.methods.getFirst();
        AbstractInsnNode push = StringTable.constantIndex(use.instructions.getFirst(), decryptor);
        assertNotNull(push);
        assertEquals(1, StringTable.intValue(push));
    }
}
