package sz.deobfuscator.narumi;

import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TryCatchBlockNode;

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * Remove try-catch blocks whose protected range holds no instruction.
 *
 * Flow cleanup deletes dead code but can leave a block whose start and end
 * labels now sit at the same offset. The class writer then emits
 * `start_pc == end_pc`, and the JVM rejects the whole class ("Illegal exception
 * table range"). Runs last.
 */
public class EmptyTryCatchTransformer extends Transformer {
    @Override
    protected void transform() {
        for (ClassWrapper wrapper : scopedClasses()) {
            for (MethodNode method : wrapper.classNode().methods) {
                if (method.tryCatchBlocks != null && method.tryCatchBlocks.removeIf(EmptyTryCatchTransformer::coversNothing)) {
                    markChange();
                }
            }
        }
    }

    private static boolean coversNothing(TryCatchBlockNode block) {
        for (AbstractInsnNode instruction = block.start; instruction != null && instruction != block.end;
             instruction = instruction.getNext()) {
            // A real instruction, not a label, line number or frame.
            if (instruction.getOpcode() >= 0) {
                return false;
            }
        }
        return true;
    }
}
