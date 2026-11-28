package szdeob;

import java.util.ArrayList;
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
 * Chooses castore or sastore by the array on the stack.
 *
 * The protected format stores into char[] and short[] with either of two opcodes
 * (the JVM runs both the same way), so the decoder cannot tell them apart. Each
 * method is analysed with types (no class hierarchy needed: assignability is
 * assumed); where the array is [C the store becomes castore, where it is [S
 * sastore. Only that opcode byte changes in the class file. Run by {@link Fix}.
 */
public final class ArrayStores {
  /** Type tracking without class loading: every reference is assumed assignable. */
  static final class Lenient extends SimpleVerifier {
    Lenient() { super(Opcodes.ASM9, null, null, null, false); }
    @Override protected boolean isInterface(Type type) { return false; }
    @Override protected Type getSuperClass(Type type) { return Type.getType(Object.class); }
    @Override protected boolean isAssignableFrom(Type a, Type b) { return true; }
    @Override protected boolean isSubTypeOf(BasicValue value, BasicValue expected) { return true; }
  }

  /** Patch data in place; return how many stores changed. */
  static int fix(byte[] data) {
    ClassNode node = new ClassNode();
    new ClassReader(data).accept(node, ClassReader.SKIP_DEBUG | ClassReader.SKIP_FRAMES);
    List<int[]> codes = codeOffsets(data);  // per method in file order: {code start, code length}
    int changed = 0;
    for (int m = 0; m < node.methods.size(); m++) {
      MethodNode method = node.methods.get(m);
      if (method.instructions.size() == 0) continue;
      List<Integer> wanted = new ArrayList<>();  // per char/short store in order: opcode or -1
      boolean any = false;
      for (AbstractInsnNode insn : method.instructions) {
        if (insn.getOpcode() == Opcodes.CASTORE || insn.getOpcode() == Opcodes.SASTORE) any = true;
      }
      if (!any) continue;
      Frame<BasicValue>[] frames;
      try {
        frames = new Analyzer<>(new Lenient()).analyze(node.name, method);
      } catch (AnalyzerException e) {
        continue;
      }
      for (int i = 0; i < method.instructions.size(); i++) {
        AbstractInsnNode insn = method.instructions.get(i);
        int op = insn.getOpcode();
        if (op != Opcodes.CASTORE && op != Opcodes.SASTORE) continue;
        Frame<BasicValue> frame = frames[i];
        int target = -1;
        if (frame != null) {
          Type array = frame.getStack(frame.getStackSize() - 3).getType();
          String descriptor = array == null ? "" : array.getDescriptor();
          if (descriptor.equals("[C")) target = Opcodes.CASTORE;
          else if (descriptor.equals("[S")) target = Opcodes.SASTORE;
        }
        wanted.add(target == op ? -1 : target);
      }
      if (wanted.stream().allMatch(w -> w == -1)) continue;
      int[] code = codes.get(m);
      int index = 0;
      for (int pc = 0; pc < code[1]; pc += length(data, code[0], pc)) {
        int op = data[code[0] + pc] & 0xff;
        if (op == Opcodes.CASTORE || op == Opcodes.SASTORE) {
          int w = wanted.get(index++);
          if (w != -1) {
            data[code[0] + pc] = (byte) w;
            changed++;
          }
        }
      }
      if (index != wanted.size()) throw new IllegalStateException(node.name + "." + method.name + ": store count");
    }
    return changed;
  }

  /** {code start, code length} of each method in file order ({-1, 0} without Code). */
  static List<int[]> codeOffsets(byte[] data) {
    ClassReader reader = new ClassReader(data);
    int u = reader.header + 6;
    u += 2 + 2 * reader.readUnsignedShort(u);  // interfaces
    int fields = reader.readUnsignedShort(u);
    u += 2;
    for (int i = 0; i < fields; i++) {
      u += 6;
      u = skipAttributes(reader, u);
    }
    List<int[]> result = new ArrayList<>();
    char[] buffer = new char[reader.getMaxStringLength()];
    int methods = reader.readUnsignedShort(u);
    u += 2;
    for (int i = 0; i < methods; i++) {
      u += 6;
      int attributes = reader.readUnsignedShort(u);
      u += 2;
      int[] code = {-1, 0};
      for (int a = 0; a < attributes; a++) {
        String name = reader.readUTF8(u, buffer);
        int length = reader.readInt(u + 2);
        if (name.equals("Code")) code = new int[] {u + 6 + 8, reader.readInt(u + 6 + 4)};
        u += 6 + length;
      }
      result.add(code);
    }
    return result;
  }

  static int skipAttributes(ClassReader reader, int u) {
    int count = reader.readUnsignedShort(u);
    u += 2;
    for (int i = 0; i < count; i++) u += 6 + reader.readInt(u + 2);
    return u;
  }

  /** Length of the standard instruction at code[pc]. */
  static int length(byte[] data, int start, int pc) {
    int op = data[start + pc] & 0xff;
    switch (op) {
      case Opcodes.TABLESWITCH: {
        int p = (pc + 4) & ~3;
        int low = readInt(data, start + p + 4), high = readInt(data, start + p + 8);
        return p - pc + 12 + 4 * (high - low + 1);
      }
      case Opcodes.LOOKUPSWITCH: {
        int p = (pc + 4) & ~3;
        return p - pc + 8 + 8 * readInt(data, start + p + 4);
      }
      case 0xc4:  // wide
        return (data[start + pc + 1] & 0xff) == Opcodes.IINC ? 6 : 4;
      default:
        return LENGTHS[op];
    }
  }

  static int readInt(byte[] b, int o) {
    return (b[o] & 0xff) << 24 | (b[o + 1] & 0xff) << 16 | (b[o + 2] & 0xff) << 8 | (b[o + 3] & 0xff);
  }

  /** Instruction lengths of JVMS opcodes 0..201 (switches and wide handled above). */
  static final int[] LENGTHS = new int[256];
  static {
    java.util.Arrays.fill(LENGTHS, 1);
    for (int op : new int[] {0x10, 0x12, 0x15, 0x16, 0x17, 0x18, 0x19, 0x36, 0x37, 0x38, 0x39, 0x3a, 0xa9, 0xbc})
      LENGTHS[op] = 2;
    for (int op : new int[] {0x11, 0x13, 0x14, 0x84, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xbb, 0xbd, 0xc0,
        0xc1, 0xc6, 0xc7}) LENGTHS[op] = 3;
    for (int op = 0x99; op <= 0xa8; op++) LENGTHS[op] = 3;  // if*, goto, jsr
    LENGTHS[0xc5] = 4;  // multianewarray
    for (int op : new int[] {0xb9, 0xba, 0xc8, 0xc9}) LENGTHS[op] = 5;  // invokeinterface/dynamic, goto_w, jsr_w
  }
}
