package sz.deobfuscator;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.analysis.Analyzer;
import org.objectweb.asm.tree.analysis.AnalyzerException;
import org.objectweb.asm.tree.analysis.BasicValue;
import org.objectweb.asm.tree.analysis.Frame;
import org.objectweb.asm.tree.analysis.SimpleVerifier;

/**
 * Choose `castore` or `sastore` by the array on the stack.
 *
 * The game's format stores into `char[]` and `short[]` with either of two
 * opcodes (its JVM runs both the same way), so the decoder cannot tell them
 * apart. Each method with such a store is analysed with types; where the array
 * is `[C` the store becomes `castore`, where it is `[S` `sastore`. Only that
 * opcode byte changes in the class file: the constant pool and everything else
 * stay as they are.
 */
public final class ArrayStores {
    private ArrayStores() {
    }

    /** Patch `data` in place; returns how many stores changed. */
    public static int fix(byte[] data) {
        ClassNode node = new ClassNode();
        new ClassReader(data).accept(node, ClassReader.SKIP_DEBUG | ClassReader.SKIP_FRAMES);

        List<int[]> codes = codeOffsets(data);
        int changed = 0;

        for (int index = 0; index < node.methods.size(); index++) {
            MethodNode method = node.methods.get(index);
            List<Integer> wanted = wantedOpcodes(node.name, method);
            if (wanted.stream().allMatch(opcode -> opcode == -1)) {
                continue;
            }

            changed += patch(data, codes.get(index), wanted, node.name + "." + method.name);
        }

        return changed;
    }

    /**
     * For every char or short store of the method, in order: the opcode it should
     * have, or -1 to leave it. A method the analyser rejects is left alone.
     */
    private static List<Integer> wantedOpcodes(String owner, MethodNode method) {
        List<Integer> wanted = new ArrayList<>();

        boolean hasStores = Arrays.stream(method.instructions.toArray()).anyMatch(ArrayStores::isCharOrShortStore);
        if (!hasStores) {
            return wanted;
        }

        Frame<BasicValue>[] frames;
        try {
            frames = new Analyzer<>(new Lenient()).analyze(owner, method);
        } catch (AnalyzerException e) {
            return wanted;
        }

        for (int index = 0; index < method.instructions.size(); index++) {
            AbstractInsnNode instruction = method.instructions.get(index);
            if (!isCharOrShortStore(instruction)) {
                continue;
            }

            // The stack holds array, index, value: the array is third from the top.
            int target = -1;
            Frame<BasicValue> frame = frames[index];
            if (frame != null) {
                Type array = frame.getStack(frame.getStackSize() - 3).getType();
                String descriptor = array == null ? "" : array.getDescriptor();
                if (descriptor.equals("[C")) {
                    target = Opcodes.CASTORE;
                } else if (descriptor.equals("[S")) {
                    target = Opcodes.SASTORE;
                }
            }

            wanted.add(target == instruction.getOpcode() ? -1 : target);
        }

        return wanted;
    }

    /** Rewrite the opcode bytes of the stores in the method's code. */
    private static int patch(byte[] data, int[] code, List<Integer> wanted, String method) {
        int start = code[0];
        int length = code[1];
        int store = 0;
        int changed = 0;

        for (int pc = 0; pc < length; pc += Instructions.length(data, start, pc)) {
            int opcode = data[start + pc] & 0xff;
            if (opcode != Opcodes.CASTORE && opcode != Opcodes.SASTORE) {
                continue;
            }

            int target = wanted.get(store++);
            if (target != -1) {
                data[start + pc] = (byte) target;
                changed++;
            }
        }

        if (store != wanted.size()) {
            throw new IllegalStateException(method + ": " + store + " stores in the code, " + wanted.size() + " analysed");
        }
        return changed;
    }

    /** {code start, code length} of each method in file order; {-1, 0} without Code. */
    static List<int[]> codeOffsets(byte[] data) {
        ClassReader reader = new ClassReader(data);
        char[] buffer = new char[reader.getMaxStringLength()];

        // After access, this and super: interfaces, then fields.
        int cursor = reader.header + 6;
        cursor += 2 + 2 * reader.readUnsignedShort(cursor);

        int fields = reader.readUnsignedShort(cursor);
        cursor += 2;
        for (int field = 0; field < fields; field++) {
            cursor = skipAttributes(reader, cursor + 6);
        }

        List<int[]> codes = new ArrayList<>();
        int methods = reader.readUnsignedShort(cursor);
        cursor += 2;

        for (int method = 0; method < methods; method++) {
            int attributes = reader.readUnsignedShort(cursor + 6);
            cursor += 8;

            int[] code = {-1, 0};
            for (int attribute = 0; attribute < attributes; attribute++) {
                String name = reader.readUTF8(cursor, buffer);
                int length = reader.readInt(cursor + 2);

                // Code: max_stack, max_locals, code_length, then the code.
                if (name.equals("Code")) {
                    code = new int[] {cursor + 6 + 8, reader.readInt(cursor + 6 + 4)};
                }
                cursor += 6 + length;
            }

            codes.add(code);
        }

        return codes;
    }

    private static int skipAttributes(ClassReader reader, int cursor) {
        int count = reader.readUnsignedShort(cursor);
        cursor += 2;

        for (int attribute = 0; attribute < count; attribute++) {
            cursor += 6 + reader.readInt(cursor + 2);
        }
        return cursor;
    }

    private static boolean isCharOrShortStore(AbstractInsnNode instruction) {
        return instruction.getOpcode() == Opcodes.CASTORE || instruction.getOpcode() == Opcodes.SASTORE;
    }

    /** Type tracking without loading classes: every reference counts as assignable. */
    private static final class Lenient extends SimpleVerifier {
        Lenient() {
            super(Opcodes.ASM9, null, null, null, false);
        }

        @Override
        protected boolean isInterface(Type type) {
            return false;
        }

        @Override
        protected Type getSuperClass(Type type) {
            return Type.getType(Object.class);
        }

        @Override
        protected boolean isAssignableFrom(Type type, Type other) {
            return true;
        }

        @Override
        protected boolean isSubTypeOf(BasicValue value, BasicValue expected) {
            return true;
        }
    }
}
