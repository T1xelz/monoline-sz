package uwu.narumi.deobfuscator.core.other.impl.stalzone;

import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FieldInsnNode;
import org.objectweb.asm.tree.InsnList;
import org.objectweb.asm.tree.InsnNode;
import org.objectweb.asm.tree.LabelNode;
import org.objectweb.asm.tree.LookupSwitchInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TableSwitchInsnNode;
import org.objectweb.asm.tree.VarInsnNode;

import java.util.ArrayList;
import java.util.List;

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * STALZONE "number strategy" raw-ify.
 *
 * Primitive (int/boolean/...) struct fields are not stored directly: the struct
 * holds a randomly chosen strategy object (field of a strategy interface — four
 * methods {@code (II)I}: two encode / two decode) and its accessor bodies do
 *
 *   setter: this.F = strategy.encode(value, key);
 *   getter: return strategy.decode(this.F, key);
 *
 * encode/decode are exact inverses for the same key (verified over all four
 * strategy classes), and F is private and only touched by these accessors, so the
 * stored encoding is unobservable. This transformer rewrites each delegating
 * accessor case block to store/return the raw value:
 *
 *   setter case -> {@code ALOAD 0; <load value param>; PUTFIELD F; RETURN}
 *   getter case -> {@code ALOAD 0; GETFIELD F; <x>RETURN}
 *
 * After this pass the accessors are direct, so {@link FieldAccessorInlineTransformer}
 * can inline their call sites too, and the strategy field + classes become dead
 * for a later cleanup pass. Purely structural (no frame analysis), so it is robust
 * against the methods whose bytecode the archive decoder left only approximately
 * valid. Run it BEFORE FieldAccessorInlineTransformer.
 */
public class NumberStrategyTransformer extends Transformer {

  @Override
  protected void transform() throws Exception {
    for (ClassWrapper cw : scopedClasses()) {
      ClassNode cn = cw.classNode();
      for (MethodNode mn : cn.methods) {
        if (mn.instructions == null || mn.instructions.size() == 0) continue;
        if (!mn.desc.startsWith("(II")) continue;
        try {
          rawifyMethod(cn, mn);
        } catch (Throwable t) {
          // leave anything unexpected untouched
        }
      }
    }
  }

  private void rawifyMethod(ClassNode cn, MethodNode mn) {
    boolean setter = Type.getReturnType(mn.desc).getSort() == Type.VOID;

    AbstractInsnNode sw = null;
    for (AbstractInsnNode in = mn.instructions.getFirst(); in != null; in = in.getNext()) {
      int op = in.getOpcode();
      if (op == Opcodes.LOOKUPSWITCH || op == Opcodes.TABLESWITCH) { sw = in; break; }
    }
    if (sw == null) return;

    List<LabelNode> targets = new ArrayList<>();
    if (sw instanceof LookupSwitchInsnNode ls) targets.addAll(ls.labels);
    else targets.addAll(((TableSwitchInsnNode) sw).labels);

    for (LabelNode target : targets) {
      rawifyCase(cn, mn, setter, target);
    }
  }

  /** Rewrite one delegating case block (ends in a return) to a direct field op. */
  private void rawifyCase(ClassNode cn, MethodNode mn, boolean setter, LabelNode target) {
    // scan the block: find a strategy invoke, and the primitive field of cn.
    FieldInsnNode primField = null;
    boolean hasInvoke = false;
    AbstractInsnNode terminator = null;
    for (AbstractInsnNode in = target.getNext(); in != null; in = in.getNext()) {
      int op = in.getOpcode();
      if (op == Opcodes.INVOKEINTERFACE || op == Opcodes.INVOKEVIRTUAL) hasInvoke = true;
      if (op == Opcodes.GETFIELD || op == Opcodes.PUTFIELD) {
        FieldInsnNode fi = (FieldInsnNode) in;
        if (fi.owner.equals(cn.name) && isPrimitive(fi.desc)) {
          boolean wantPut = setter;
          if ((op == Opcodes.PUTFIELD) == wantPut) primField = fi;
        }
      }
      if (isReturn(op)) { terminator = in; break; }
    }
    if (!hasInvoke || primField == null || terminator == null) return; // not delegating / not matched

    // Build the direct replacement.
    InsnList repl = new InsnList();
    if (setter) {
      int valLocal = valueLocalIndex(mn.desc);
      Type valType = Type.getArgumentTypes(mn.desc)[2];
      repl.add(new VarInsnNode(Opcodes.ALOAD, 0));
      repl.add(new VarInsnNode(valType.getOpcode(Opcodes.ILOAD), valLocal));
      repl.add(new FieldInsnNode(Opcodes.PUTFIELD, cn.name, primField.name, primField.desc));
      repl.add(new InsnNode(Opcodes.RETURN));
    } else {
      Type retType = Type.getReturnType(mn.desc);
      repl.add(new VarInsnNode(Opcodes.ALOAD, 0));
      repl.add(new FieldInsnNode(Opcodes.GETFIELD, cn.name, primField.name, primField.desc));
      repl.add(new InsnNode(retType.getOpcode(Opcodes.IRETURN)));
    }

    // Remove the old block [target.getNext() .. terminator] and insert replacement.
    InsnList list = mn.instructions;
    AbstractInsnNode cur = target.getNext();
    while (cur != null && cur != terminator) {
      AbstractInsnNode next = cur.getNext();
      list.remove(cur);
      cur = next;
    }
    list.remove(terminator);
    list.insert(target, repl);
    markChange();
  }

  private static boolean isPrimitive(String desc) {
    return desc.length() == 1 && "ZBCSIJFD".indexOf(desc.charAt(0)) >= 0;
  }

  private static boolean isReturn(int op) {
    return op == Opcodes.RETURN || op == Opcodes.IRETURN || op == Opcodes.LRETURN
        || op == Opcodes.FRETURN || op == Opcodes.DRETURN || op == Opcodes.ARETURN;
  }

  /** Local slot of the value param for a setter (II<T>)V: this=0, n=1, n2=2, val=3. */
  private static int valueLocalIndex(String desc) {
    return 3;
  }
}
