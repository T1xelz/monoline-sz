package szdeob.fixtures;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.LinkedHashSet;
import java.util.Random;
import java.util.Set;

import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Label;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

public final class OpcodeFixtures implements Opcodes {
    private static int checkId;
    private final Path output;
    private final String prefix;

    private OpcodeFixtures(Path output, String prefix) {
        this.output = output;
        this.prefix = prefix;
    }

    public static void main(String[] args) throws IOException {
        if (args.length < 1 || args.length > 2) {
            throw new IllegalArgumentException("expected output directory and optional internal class prefix");
        }
        OpcodeFixtures fixtures = new OpcodeFixtures(Path.of(args[0]), args.length == 2 ? args[1] : "szdeob/fixtures/opcodes");
        fixtures.constants();
        fixtures.integers();
        fixtures.longs();
        fixtures.floats();
        fixtures.floatPool();
        fixtures.doubles();
        fixtures.conversions();
        fixtures.stack();
        fixtures.locals();
        fixtures.arrays();
        fixtures.returns();
        fixtures.control();
        fixtures.legacy();
    }

    private ClassWriter writer(String name) {
        return writer(name, false);
    }

    private ClassWriter writer(String name, boolean widePool) {
        checkId = 0;
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_FRAMES | ClassWriter.COMPUTE_MAXS);
        if (widePool) {
            for (int index = 0; index < 256; index++) {
                writer.newConst(0x6b000000 + index);
            }
        }
        writer.visit(V9, ACC_PUBLIC | ACC_FINAL, name, null, "java/lang/Object", null);
        mainMethod(writer, name);
        return writer;
    }

    private static void mainMethod(ClassWriter writer, String name) {
        MethodVisitor main = writer.visitMethod(ACC_PUBLIC | ACC_STATIC, "main", "([Ljava/lang/String;)V", null, null);
        main.visitCode();
        main.visitFieldInsn(GETSTATIC, "java/lang/System", "out", "Ljava/io/PrintStream;");
        main.visitMethodInsn(INVOKESTATIC, name, "value", "()I", false);
        main.visitMethodInsn(INVOKEVIRTUAL, "java/io/PrintStream", "println", "(I)V", false);
        main.visitInsn(RETURN);
        main.visitMaxs(0, 0);
        main.visitEnd();
    }

    private MethodVisitor method(ClassWriter writer) {
        MethodVisitor method = writer.visitMethod(ACC_PUBLIC | ACC_STATIC, "value", "()I", null, null);
        method.visitCode();
        return method;
    }

    private void finish(String name, ClassWriter writer, MethodVisitor method) throws IOException {
        push(method, 42);
        method.visitInsn(IRETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();
        save(name, writer);
    }

    private void save(String name, ClassWriter writer) throws IOException {
        writer.visitEnd();
        Path target = output.resolve(name + ".class");
        Files.createDirectories(target.getParent());
        Files.write(target, writer.toByteArray());
    }

    private static void push(MethodVisitor method, Object value) {
        if (value == null) {
            method.visitInsn(ACONST_NULL);
        } else if (value instanceof Integer) {
            int integer = (Integer) value;
            if (integer >= -1 && integer <= 5) {
                method.visitInsn(ICONST_0 + integer);
            } else if (integer >= Byte.MIN_VALUE && integer <= Byte.MAX_VALUE) {
                method.visitIntInsn(BIPUSH, integer);
            } else if (integer >= Short.MIN_VALUE && integer <= Short.MAX_VALUE) {
                method.visitIntInsn(SIPUSH, integer);
            } else {
                method.visitLdcInsn(integer);
            }
        } else {
            method.visitLdcInsn(value);
        }
    }

    private static void check(MethodVisitor method, Object expected) {
        int currentCheck = ++checkId;
        push(method, expected);
        int branch = IF_ICMPEQ;
        if (expected instanceof Long) {
            method.visitInsn(LCMP);
            branch = IFEQ;
        } else if (expected instanceof Float) {
            method.visitInsn(FCMPL);
            branch = IFEQ;
        } else if (expected instanceof Double) {
            method.visitInsn(DCMPL);
            branch = IFEQ;
        }
        Label good = new Label();
        method.visitJumpInsn(branch, good);
        method.visitTypeInsn(NEW, "java/lang/AssertionError");
        method.visitInsn(DUP);
        push(method, currentCheck);
        method.visitMethodInsn(INVOKESTATIC, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", false);
        method.visitMethodInsn(INVOKESPECIAL, "java/lang/AssertionError", "<init>", "(Ljava/lang/Object;)V", false);
        method.visitInsn(ATHROW);
        method.visitLabel(good);
    }

    private static void binary(MethodVisitor method, int opcode, Object left, Object right, Object expected) {
        push(method, left);
        push(method, right);
        method.visitInsn(opcode);
        check(method, expected);
    }

    private void constants() throws IOException {
        String name = prefix + "/OpcodeConstants";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        method.visitInsn(NOP);
        for (int value = -1; value <= 5; value++) {
            method.visitInsn(ICONST_0 + value);
            check(method, value);
        }
        for (int value = 0; value <= 1; value++) {
            method.visitInsn(LCONST_0 + value);
            check(method, (long) value);
            method.visitInsn(DCONST_0 + value);
            check(method, (double) value);
        }
        for (int value = 0; value <= 2; value++) {
            method.visitInsn(FCONST_0 + value);
            check(method, (float) value);
        }
        finish(name, writer, method);
    }

    private void integers() throws IOException {
        String name = prefix + "/OpcodeIntegers";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {IADD, ISUB, IMUL, IDIV, IREM, IAND, IOR, IXOR, ISHL, ISHR, IUSHR};
        int[] expected = {10, 4, 21, 2, 1, 3, 7, 4, 56, 0, 0};
        for (int index = 0; index < opcodes.length; index++) {
            binary(method, opcodes[index], 7, 3, expected[index]);
        }
        binary(method, IADD, Integer.MAX_VALUE, 1, Integer.MIN_VALUE);
        binary(method, IDIV, Integer.MIN_VALUE, -1, Integer.MIN_VALUE);
        binary(method, ISHL, 1, 33, 2);
        binary(method, IUSHR, -1, 1, Integer.MAX_VALUE);
        push(method, 42);
        method.visitInsn(INEG);
        check(method, -42);
        finish(name, writer, method);
    }

    private void longs() throws IOException {
        String name = prefix + "/OpcodeLongs";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {LADD, LSUB, LMUL, LDIV, LREM, LAND, LOR, LXOR};
        long[] expected = {10, 4, 21, 2, 1, 3, 7, 4};
        for (int index = 0; index < opcodes.length; index++) {
            binary(method, opcodes[index], 7L, 3L, expected[index]);
        }
        binary(method, LADD, Long.MAX_VALUE, 1L, Long.MIN_VALUE);
        binary(method, LDIV, Long.MIN_VALUE, -1L, Long.MIN_VALUE);
        binary(method, LSHL, 1L, 65, 2L);
        binary(method, LSHR, -8L, 2, -2L);
        binary(method, LUSHR, -1L, 1, Long.MAX_VALUE);
        push(method, 42L);
        method.visitInsn(LNEG);
        check(method, -42L);
        finish(name, writer, method);
    }

    private void floats() throws IOException {
        String name = prefix + "/OpcodeFloats";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {FADD, FSUB, FMUL, FDIV, FREM};
        float[] expected = {10, 4, 21, 2, 1};
        for (int index = 0; index < opcodes.length; index++) {
            binary(method, opcodes[index], 7F, 3F,
                    index == 3 ? 7F / 3F : expected[index]);
        }
        push(method, 42F);
        method.visitInsn(FNEG);
        check(method, -42F);
        push(method, Float.NaN);
        push(method, 1F);
        method.visitInsn(FCMPG);
        check(method, 1);
        push(method, Float.NaN);
        push(method, 1F);
        method.visitInsn(FCMPL);
        check(method, -1);
        binary(method, FDIV, 1F, 0F, Float.POSITIVE_INFINITY);
        push(method, 0F);
        method.visitInsn(FNEG);
        method.visitMethodInsn(INVOKESTATIC, "java/lang/Float", "floatToRawIntBits", "(F)I", false);
        check(method, Integer.MIN_VALUE);
        finish(name, writer, method);
    }

    private void doubles() throws IOException {
        String name = prefix + "/OpcodeDoubles";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {DADD, DSUB, DMUL, DDIV, DREM};
        double[] expected = {10, 4, 21, 7D / 3D, 1};
        for (int index = 0; index < opcodes.length; index++) {
            binary(method, opcodes[index], 7D, 3D, expected[index]);
        }
        push(method, 42D);
        method.visitInsn(DNEG);
        check(method, -42D);
        push(method, Double.NaN);
        push(method, 1D);
        method.visitInsn(DCMPG);
        check(method, 1);
        push(method, Double.NaN);
        push(method, 1D);
        method.visitInsn(DCMPL);
        check(method, -1);
        binary(method, DDIV, -1D, 0D, Double.NEGATIVE_INFINITY);
        push(method, 0D);
        method.visitInsn(DNEG);
        method.visitMethodInsn(INVOKESTATIC, "java/lang/Double", "doubleToRawLongBits", "(D)J", false);
        check(method, Long.MIN_VALUE);
        finish(name, writer, method);
    }

    private void floatPool() throws IOException {
        String name = prefix + "/OpcodeFloatPool";
        ClassWriter writer = writer(name, true);
        MethodVisitor method = method(writer);
        Set<Integer> patterns = new LinkedHashSet<>();
        for (int bits : new int[]{0, 0x80000000, 0x7f800000, 0xff800000, 0x7fc00000,
                0x7fc12345, 0xffc12345, 1, 0x80000001, 0x007fffff, 0x807fffff,
                0x00800000, 0x80800000, 0x7f7fffff, 0xff7fffff, 0x3f800000,
                0xbf800000, 0x40155555}) {
            patterns.add(bits);
        }
        for (int bit = 0; bit < 32; bit++) {
            patterns.add(1 << bit);
            patterns.add(~(1 << bit));
        }
        Random random = new Random(0xe6299L);
        int finiteRandomPatterns = 0;
        while (finiteRandomPatterns < 128) {
            int bits = random.nextInt();
            if ((bits & 0x7f800000) != 0x7f800000 && patterns.add(bits)) {
                finiteRandomPatterns++;
            }
        }
        for (int pass = 0; pass < 2; pass++) {
            String helperName = "pass" + pass;
            MethodVisitor helper = writer.visitMethod(ACC_PRIVATE | ACC_STATIC, helperName, "()V", null, null);
            helper.visitCode();
            for (int bits : patterns) {
                float value = Float.intBitsToFloat(bits);
                helper.visitLdcInsn(value);
                if (Float.isNaN(value)) {
                    helper.visitMethodInsn(INVOKESTATIC, "java/lang/Float", "isNaN", "(F)Z", false);
                    check(helper, 1);
                } else {
                    helper.visitMethodInsn(INVOKESTATIC, "java/lang/Float", "floatToRawIntBits", "(F)I", false);
                    check(helper, bits);
                }
            }
            helper.visitInsn(RETURN);
            helper.visitMaxs(0, 0);
            helper.visitEnd();
            method.visitMethodInsn(INVOKESTATIC, name, helperName, "()V", false);
        }
        finish(name, writer, method);
    }

    private void conversions() throws IOException {
        String name = prefix + "/OpcodeConversions";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {I2L, I2F, I2D, L2I, L2F, L2D, F2I, F2L, F2D, D2I, D2L, D2F, I2B, I2C, I2S};
        Object[] inputs = {42, 42, 42, 42L, 42L, 42L, 42F, 42F, 42F, 42D, 42D, 42D, 255, -1, 65535};
        Object[] expected = {42L, 42F, 42D, 42, 42F, 42D, 42, 42L, 42D, 42, 42L, 42F, -1, 65535, -1};
        for (int index = 0; index < opcodes.length; index++) {
            push(method, inputs[index]);
            method.visitInsn(opcodes[index]);
            check(method, expected[index]);
        }
        push(method, Double.NaN);
        method.visitInsn(D2I);
        check(method, 0);
        push(method, Double.POSITIVE_INFINITY);
        method.visitInsn(D2L);
        check(method, Long.MAX_VALUE);
        finish(name, writer, method);
    }

    private static void rearrange(MethodVisitor method, int opcode, Object[] input, Object[] output) {
        for (Object value : input) {
            push(method, value);
        }
        method.visitInsn(opcode);
        for (int index = output.length - 1; index >= 0; index--) {
            check(method, output[index]);
        }
    }

    private void stack() throws IOException {
        String name = prefix + "/OpcodeStack";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        rearrange(method, DUP, new Object[]{1}, new Object[]{1, 1});
        rearrange(method, DUP_X1, new Object[]{1, 2}, new Object[]{2, 1, 2});
        rearrange(method, DUP_X2, new Object[]{1, 2, 3}, new Object[]{3, 1, 2, 3});
        rearrange(method, DUP_X2, new Object[]{1L, 2}, new Object[]{2, 1L, 2});
        rearrange(method, DUP2, new Object[]{1, 2}, new Object[]{1, 2, 1, 2});
        rearrange(method, DUP2, new Object[]{1L}, new Object[]{1L, 1L});
        rearrange(method, DUP2_X1, new Object[]{1, 2, 3}, new Object[]{2, 3, 1, 2, 3});
        rearrange(method, DUP2_X1, new Object[]{1, 2L}, new Object[]{2L, 1, 2L});
        rearrange(method, DUP2_X2, new Object[]{1, 2, 3, 4}, new Object[]{3, 4, 1, 2, 3, 4});
        rearrange(method, DUP2_X2, new Object[]{1L, 2, 3}, new Object[]{2, 3, 1L, 2, 3});
        rearrange(method, DUP2_X2, new Object[]{1, 2, 3L}, new Object[]{3L, 1, 2, 3L});
        rearrange(method, DUP2_X2, new Object[]{1L, 2L}, new Object[]{2L, 1L, 2L});
        rearrange(method, SWAP, new Object[]{1, 2}, new Object[]{2, 1});
        rearrange(method, POP, new Object[]{1, 2}, new Object[]{1});
        rearrange(method, POP2, new Object[]{1, 2, 3}, new Object[]{1});
        rearrange(method, POP2, new Object[]{1, 2L}, new Object[]{1});
        finish(name, writer, method);
    }

    private void locals() throws IOException {
        String name = prefix + "/OpcodeLocals";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] stores = {ISTORE, LSTORE, FSTORE, DSTORE};
        int[] loads = {ILOAD, LLOAD, FLOAD, DLOAD};
        Object[] values = {42, 42L, 42F, 42D};
        for (int index = 0; index < stores.length; index++) {
            for (int slot : new int[]{0, 1, 2, 3, 7, 259}) {
                push(method, values[index]);
                method.visitVarInsn(stores[index], slot);
                method.visitVarInsn(loads[index], slot);
                check(method, values[index]);
            }
        }
        push(method, 1);
        method.visitVarInsn(ISTORE, 259);
        method.visitIincInsn(259, 1000);
        method.visitVarInsn(ILOAD, 259);
        check(method, 1001);
        method.visitInsn(ACONST_NULL);
        method.visitVarInsn(ASTORE, 259);
        method.visitVarInsn(ALOAD, 259);
        Label good = new Label();
        method.visitJumpInsn(IFNULL, good);
        method.visitInsn(ACONST_NULL);
        method.visitInsn(ATHROW);
        method.visitLabel(good);
        finish(name, writer, method);
    }

    private void arrays() throws IOException {
        String name = prefix + "/OpcodeArrays";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] types = {T_BOOLEAN, T_BYTE, T_CHAR, T_SHORT, T_INT, T_LONG, T_FLOAT, T_DOUBLE};
        int[] stores = {BASTORE, BASTORE, CASTORE, SASTORE, IASTORE, LASTORE, FASTORE, DASTORE};
        int[] loads = {BALOAD, BALOAD, CALOAD, SALOAD, IALOAD, LALOAD, FALOAD, DALOAD};
        Object[] values = {1, -42, 65535, -32000, 42, 42L, 42F, 42D};
        Object[] zeros = {0, 0, 0, 0, 0, 0L, 0F, 0D};
        for (int index = 0; index < types.length; index++) {
            push(method, 3);
            method.visitIntInsn(NEWARRAY, types[index]);
            method.visitVarInsn(ASTORE, 0);
            method.visitVarInsn(ALOAD, 0);
            push(method, 1);
            push(method, values[index]);
            method.visitInsn(stores[index]);
            method.visitVarInsn(ALOAD, 0);
            push(method, 1);
            method.visitInsn(loads[index]);
            check(method, values[index]);
            for (int neighbor : new int[]{0, 2}) {
                method.visitVarInsn(ALOAD, 0);
                push(method, neighbor);
                method.visitInsn(loads[index]);
                check(method, zeros[index]);
            }
            method.visitVarInsn(ALOAD, 0);
            method.visitInsn(ARRAYLENGTH);
            check(method, 3);
        }
        push(method, 2);
        method.visitTypeInsn(ANEWARRAY, "java/lang/String");
        method.visitInsn(DUP);
        push(method, 0);
        method.visitLdcInsn("ok");
        method.visitInsn(AASTORE);
        push(method, 0);
        method.visitInsn(AALOAD);
        method.visitTypeInsn(CHECKCAST, "java/lang/String");
        method.visitMethodInsn(INVOKEVIRTUAL, "java/lang/String", "length", "()I", false);
        check(method, 2);
        push(method, 2);
        push(method, 3);
        method.visitMultiANewArrayInsn("[[I", 2);
        push(method, 0);
        method.visitInsn(AALOAD);
        method.visitInsn(ARRAYLENGTH);
        check(method, 3);
        finish(name, writer, method);
    }

    private void returns() throws IOException {
        String name = prefix + "/OpcodeReturns";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        int[] opcodes = {LRETURN, FRETURN, DRETURN, ARETURN};
        String[] descriptors = {"()J", "()F", "()D", "()Ljava/lang/String;"};
        Object[] values = {42L, 42F, 42D, "answer"};
        for (int index = 0; index < opcodes.length; index++) {
            String helperName = "result" + index;
            MethodVisitor helper = writer.visitMethod(ACC_PUBLIC | ACC_STATIC, helperName,
                    descriptors[index], null, null);
            helper.visitCode();
            push(helper, values[index]);
            helper.visitInsn(opcodes[index]);
            helper.visitMaxs(0, 0);
            helper.visitEnd();
            method.visitMethodInsn(INVOKESTATIC, name, helperName, descriptors[index], false);
            if (index == 3) {
                method.visitMethodInsn(INVOKEVIRTUAL, "java/lang/String", "length", "()I", false);
                check(method, 6);
            } else {
                check(method, values[index]);
            }
        }
        finish(name, writer, method);
    }

    private static void conditional(MethodVisitor method, int opcode, Object[] operands, boolean taken) {
        for (Object operand : operands) {
            push(method, operand);
        }
        Label target = new Label();
        Label merged = new Label();
        method.visitJumpInsn(opcode, target);
        push(method, 0);
        method.visitJumpInsn(GOTO, merged);
        method.visitLabel(target);
        push(method, 1);
        method.visitLabel(merged);
        check(method, taken ? 1 : 0);
    }

    private static boolean comparison(int opcode, int left, int right) {
        switch (opcode) {
            case IFEQ:
            case IF_ICMPEQ:
                return left == right;
            case IFNE:
            case IF_ICMPNE:
                return left != right;
            case IFLT:
            case IF_ICMPLT:
                return left < right;
            case IFGE:
            case IF_ICMPGE:
                return left >= right;
            case IFGT:
            case IF_ICMPGT:
                return left > right;
            case IFLE:
            case IF_ICMPLE:
                return left <= right;
            default:
                throw new IllegalArgumentException("unexpected comparison opcode");
        }
    }

    private static void switchMethod(ClassWriter writer, String name, int alignment, boolean sparse) {
        MethodVisitor method = writer.visitMethod(ACC_PUBLIC | ACC_STATIC, name, "(I)I", null, null);
        method.visitCode();
        for (int index = 0; index < alignment; index++) {
            method.visitInsn(NOP);
        }
        method.visitVarInsn(ILOAD, 0);
        Label fallback = new Label();
        Label[] targets = {new Label(), new Label(), new Label()};
        if (sparse) {
            method.visitLookupSwitchInsn(fallback, new int[]{-100, 4, 1000}, targets);
        } else {
            method.visitTableSwitchInsn(3, 5, fallback, targets);
        }
        for (int index = 0; index < targets.length; index++) {
            method.visitLabel(targets[index]);
            push(method, (index + 1) * 11);
            method.visitInsn(IRETURN);
        }
        method.visitLabel(fallback);
        push(method, 44);
        method.visitInsn(IRETURN);
        method.visitMaxs(0, 0);
        method.visitEnd();
    }

    private static void longBranchMethod(ClassWriter writer) {
        MethodVisitor method = writer.visitMethod(ACC_PUBLIC | ACC_STATIC, "longBranch", "()I", null, null);
        method.visitCode();
        push(method, 0);
        method.visitVarInsn(ISTORE, 0);
        Label distant = new Label();
        Label near = new Label();
        method.visitJumpInsn(GOTO, distant);
        method.visitLabel(near);
        for (int index = 0; index < 33000; index++) {
            method.visitInsn(NOP);
        }
        method.visitVarInsn(ILOAD, 0);
        method.visitInsn(IRETURN);
        method.visitLabel(distant);
        push(method, 42);
        method.visitVarInsn(ISTORE, 0);
        method.visitJumpInsn(GOTO, near);
        method.visitMaxs(0, 0);
        method.visitEnd();
    }

    private void control() throws IOException {
        String name = prefix + "/OpcodeControl";
        ClassWriter writer = writer(name);
        MethodVisitor method = method(writer);
        for (int opcode = IFEQ; opcode <= IFLE; opcode++) {
            for (int value : new int[]{-1, 0, 1}) {
                conditional(method, opcode, new Object[]{value}, comparison(opcode, value, 0));
            }
        }
        for (int opcode = IF_ICMPEQ; opcode <= IF_ICMPLE; opcode++) {
            for (int[] pair : new int[][]{{-1, 1}, {1, -1}, {0, 0}}) {
                conditional(method, opcode, new Object[]{pair[0], pair[1]},
                        comparison(opcode, pair[0], pair[1]));
            }
        }
        for (int opcode : new int[]{IF_ACMPEQ, IF_ACMPNE}) {
            conditional(method, opcode, new Object[]{"same", "same"}, opcode == IF_ACMPEQ);
            conditional(method, opcode, new Object[]{"left", "right"}, opcode == IF_ACMPNE);
        }
        for (int opcode : new int[]{IFNULL, IFNONNULL}) {
            conditional(method, opcode, new Object[]{null}, opcode == IFNULL);
            conditional(method, opcode, new Object[]{"present"}, opcode == IFNONNULL);
        }
        for (int alignment = 0; alignment < 4; alignment++) {
            for (boolean sparse : new boolean[]{false, true}) {
                String helper = (sparse ? "lookup" : "table") + alignment;
                switchMethod(writer, helper, alignment, sparse);
                int[] keys = sparse ? new int[]{-100, 4, 1000, 0} : new int[]{3, 4, 5, 0};
                for (int index = 0; index < keys.length; index++) {
                    push(method, keys[index]);
                    method.visitMethodInsn(INVOKESTATIC, name, helper, "(I)I", false);
                    check(method, (index + 1) * 11);
                }
            }
        }
        longBranchMethod(writer);
        method.visitMethodInsn(INVOKESTATIC, name, "longBranch", "()I", false);
        check(method, 42);
        finish(name, writer, method);
    }

    private void legacy() throws IOException {
        String name = prefix + "/OpcodeLegacy49";
        ClassWriter writer = new ClassWriter(ClassWriter.COMPUTE_MAXS);
        writer.visit(V1_5, ACC_PUBLIC | ACC_FINAL, name, null, "java/lang/Object", null);
        mainMethod(writer, name);
        MethodVisitor method = method(writer);
        Label near = new Label();
        Label far = new Label();
        push(method, 0);
        method.visitVarInsn(ISTORE, 1);
        method.visitJumpInsn(JSR, near);
        method.visitJumpInsn(JSR, far);
        method.visitVarInsn(ILOAD, 1);
        method.visitInsn(IRETURN);
        method.visitLabel(near);
        method.visitVarInsn(ASTORE, 0);
        method.visitIincInsn(1, 20);
        method.visitVarInsn(RET, 0);
        for (int index = 0; index < 33000; index++) {
            method.visitInsn(NOP);
        }
        method.visitLabel(far);
        method.visitVarInsn(ASTORE, 0);
        method.visitIincInsn(1, 22);
        method.visitVarInsn(RET, 0);
        method.visitMaxs(0, 0);
        method.visitEnd();
        save(name, writer);
    }
}
