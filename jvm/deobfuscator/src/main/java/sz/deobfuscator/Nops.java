package sz.deobfuscator;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FrameNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TryCatchBlockNode;

/**
 * Remove the `nop` instructions the protection pads every method with.
 *
 * Frames are read expanded. A `nop` changes no state, so after removal a frame
 * that is left at the same offset as the next one is dropped, and the writer
 * compresses the rest again. Try-catch blocks that covered only `nop`s are
 * removed: the JVM rejects empty ranges. The constant pool is copied unchanged.
 */
public final class Nops {
    private Nops() {
    }

    /** The class without `nop`s, and how many were removed; the same bytes when there were none. */
    public record Result(byte[] data, int removed) {
    }

    public static Result strip(byte[] data) {
        ClassReader reader = new ClassReader(data);
        ClassNode node = new ClassNode();
        reader.accept(node, ClassReader.EXPAND_FRAMES);

        int removed = 0;
        for (MethodNode method : node.methods) {
            removed += strip(method);
        }

        if (removed == 0) {
            return new Result(data, 0);
        }

        // Writing with the reader keeps the constant pool as it was.
        ClassWriter writer = new ClassWriter(reader, 0);
        node.accept(writer);
        return new Result(writer.toByteArray(), removed);
    }

    private static int strip(MethodNode method) {
        int removed = 0;

        // The last frame with no real instruction after it yet.
        FrameNode pending = null;

        for (AbstractInsnNode instruction = method.instructions.getFirst(); instruction != null; ) {
            AbstractInsnNode next = instruction.getNext();

            if (instruction.getOpcode() == Opcodes.NOP) {
                method.instructions.remove(instruction);
                removed++;
            } else if (instruction instanceof FrameNode frame) {
                if (pending != null) {
                    method.instructions.remove(pending); // at the same offset as this one
                }
                pending = frame;
            } else if (instruction.getOpcode() >= 0) {
                pending = null;
            }

            instruction = next;
        }

        if (method.tryCatchBlocks != null) {
            method.tryCatchBlocks.removeIf(Nops::coversNothing);
        }
        return removed;
    }

    private static boolean coversNothing(TryCatchBlockNode block) {
        for (AbstractInsnNode instruction = block.start; instruction != null && instruction != block.end;
             instruction = instruction.getNext()) {
            if (instruction.getOpcode() >= 0) {
                return false;
            }
        }
        return true;
    }
}
