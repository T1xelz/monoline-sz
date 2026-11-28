package uwu.narumi.deobfuscator.core.other.impl.stalzone;

import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TryCatchBlockNode;

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * Remove try-catch blocks whose protected range holds no instruction.
 *
 * Flow cleanup deletes dead code but can leave a block whose start and end labels
 * now sit at the same offset. The class writer then emits start_pc == end_pc and
 * HotSpot rejects the whole class ("Illegal exception table range"). Run last.
 */
public class EmptyTryCatchTransformer extends Transformer {

  @Override
  protected void transform() throws Exception {
    for (ClassWrapper cw : scopedClasses()) {
      for (MethodNode method : cw.classNode().methods) {
        if (method.tryCatchBlocks != null
            && method.tryCatchBlocks.removeIf(EmptyTryCatchTransformer::empty)) markChange();
      }
    }
  }

  static boolean empty(TryCatchBlockNode block) {
    for (AbstractInsnNode insn = block.start; insn != null && insn != block.end; insn = insn.getNext()) {
      if (insn.getOpcode() >= 0) return false;  // a real instruction, not a label/line/frame
    }
    return true;
  }
}
