package sz.deobfuscator;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.Arrays;

import org.junit.jupiter.api.Test;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Label;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.MethodNode;

/** The fixes on small classes built with ASM, shaped like the decoder's output. */
class FixTest {
    /** `static void store(T[] array)`: array[0] = 65 with the given store opcode. */
    private static byte[] storeClass(String arrayDescriptor, int storeOpcode) {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(Opcodes.V1_6, Opcodes.ACC_PUBLIC, "Test", null, "java/lang/Object", null);

        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "store", "(" + arrayDescriptor + ")V", null, null);
        method.visitCode();
        method.visitVarInsn(Opcodes.ALOAD, 0);
        method.visitInsn(Opcodes.ICONST_0);
        method.visitIntInsn(Opcodes.BIPUSH, 65);
        method.visitInsn(storeOpcode);
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();

        writer.visitEnd();
        return writer.toByteArray();
    }

    private static int[] opcodes(byte[] data, String methodName) {
        ClassNode node = new ClassNode();
        new ClassReader(data).accept(node, 0);

        MethodNode method = node.methods.stream().filter(m -> m.name.equals(methodName)).findFirst().orElseThrow();
        return Arrays.stream(method.instructions.toArray())
            .mapToInt(AbstractInsnNode::getOpcode)
            .filter(opcode -> opcode >= 0)
            .toArray();
    }

    @Test
    void charArraysGetCastore() {
        byte[] data = storeClass("[C", Opcodes.SASTORE);

        assertEquals(1, ArrayStores.fix(data));
        assertEquals(Opcodes.CASTORE, opcodes(data, "store")[3]);
    }

    @Test
    void shortArraysGetSastore() {
        byte[] data = storeClass("[S", Opcodes.CASTORE);

        assertEquals(1, ArrayStores.fix(data));
        assertEquals(Opcodes.SASTORE, opcodes(data, "store")[3]);
    }

    @Test
    void rightStoresAreLeftAlone() {
        byte[] data = storeClass("[C", Opcodes.CASTORE);
        byte[] before = data.clone();

        assertEquals(0, ArrayStores.fix(data));
        assertArrayEquals(before, data);
    }

    @Test
    void nopsAndTheirEmptyHandlersAreRemoved() {
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(Opcodes.V1_6, Opcodes.ACC_PUBLIC, "Test", null, "java/lang/Object", null);

        // try { nop; nop } catch (Throwable) { return } return
        MethodVisitor method = writer.visitMethod(Opcodes.ACC_STATIC, "padded", "()V", null, null);
        Label start = new Label();
        Label end = new Label();
        Label handler = new Label();
        method.visitCode();
        method.visitTryCatchBlock(start, end, handler, "java/lang/Throwable");
        method.visitLabel(start);
        method.visitInsn(Opcodes.NOP);
        method.visitInsn(Opcodes.NOP);
        method.visitLabel(end);
        method.visitInsn(Opcodes.RETURN);
        method.visitLabel(handler);
        method.visitInsn(Opcodes.POP);
        method.visitInsn(Opcodes.RETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();
        writer.visitEnd();

        Nops.Result result = Nops.strip(writer.toByteArray());

        assertEquals(2, result.removed());
        assertTrue(Arrays.stream(opcodes(result.data(), "padded")).noneMatch(opcode -> opcode == Opcodes.NOP));

        ClassNode node = new ClassNode();
        new ClassReader(result.data()).accept(node, 0);
        assertTrue(node.methods.getFirst().tryCatchBlocks.isEmpty());
    }

    @Test
    void classesWithoutNopsKeepTheirBytes() {
        byte[] data = storeClass("[C", Opcodes.CASTORE);

        Nops.Result result = Nops.strip(data);

        assertEquals(0, result.removed());
        assertArrayEquals(data, result.data());
    }
}
