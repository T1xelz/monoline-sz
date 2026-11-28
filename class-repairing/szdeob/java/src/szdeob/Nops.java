package szdeob;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FrameNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TryCatchBlockNode;

/**
 * Remove the nop instructions the protection pads every method with.
 *
 * Frames are read expanded, so a frame left at the same offset as the next one
 * (only nops were between them, and a nop changes no state) can be dropped
 * alone; the writer recompresses the rest. Try-catch blocks that covered only
 * nops are removed (HotSpot rejects empty ranges). The constant pool is copied
 * unchanged. Run by {@link Fix}.
 */
public final class Nops {
  static byte[] strip(byte[] data, int[] removed) {
    ClassReader reader = new ClassReader(data);
    ClassNode node = new ClassNode();
    reader.accept(node, ClassReader.EXPAND_FRAMES);
    for (MethodNode method : node.methods) {
      if (method.instructions.size() == 0) continue;
      FrameNode frame = null;  // last frame with no real instruction after it yet
      for (AbstractInsnNode insn = method.instructions.getFirst(); insn != null; ) {
        AbstractInsnNode next = insn.getNext();
        if (insn.getOpcode() == Opcodes.NOP) {
          method.instructions.remove(insn);
          removed[0]++;
        } else if (insn instanceof FrameNode current) {
          if (frame != null) method.instructions.remove(frame);  // same offset as this one
          frame = current;
        } else if (insn.getOpcode() >= 0) {
          frame = null;
        }
        insn = next;
      }
      if (method.tryCatchBlocks != null) method.tryCatchBlocks.removeIf(Nops::empty);
    }
    if (removed[0] == 0) return data;
    ClassWriter writer = new ClassWriter(reader, 0);
    node.accept(writer);
    return writer.toByteArray();
  }

  static boolean empty(TryCatchBlockNode block) {
    for (AbstractInsnNode insn = block.start; insn != null && insn != block.end; insn = insn.getNext()) {
      if (insn.getOpcode() >= 0) return false;
    }
    return true;
  }
}
