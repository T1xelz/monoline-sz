package uwu.narumi.deobfuscator.core.other.impl.stalzone;

import java.util.HashMap;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;

import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FieldInsnNode;
import org.objectweb.asm.tree.FieldNode;
import org.objectweb.asm.tree.LookupSwitchInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TableSwitchInsnNode;
import org.objectweb.asm.tree.TypeInsnNode;
import org.objectweb.asm.tree.VarInsnNode;

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * Remove the dead "number strategy" state left behind after
 * {@link NumberStrategyTransformer} raw-ifies the accessors.
 *
 * Once the accessors store/return raw values, the strategy object field is never
 * read anywhere, so its declaration and its {@code <init>} assignment are dead.
 * The assignment is a stack-neutral block
 *
 *   aload_0; new java/util/Random; dup; invokespecial Random.<init>;
 *   iconst_4; invokevirtual Random.nextInt; tableswitch { case: new Impl; dup;
 *   invokespecial Impl.<init>; putfield strategyField }
 *
 * (the receiver pushed before {@code new Random} is consumed by the putfield in
 * each case). This transformer, for every strategy-interface-typed field that is
 * never read program-wide, removes that block (and any plain
 * {@code new Impl; putfield} variant) and the field declaration. Removal of
 * instructions relies on the deobfuscator running with COMPUTE_FRAMES so stack
 * maps / offsets are recomputed. Orphaned strategy classes are then unreferenced
 * and can be dropped by a tree-shake step.
 *
 * A strategy interface is one whose methods are all {@code (<prim>I)<prim>} (the
 * encode/decode pairs). Run AFTER NumberStrategyTransformer.
 */
public class DeadStrategyCleanTransformer extends Transformer {

  @Override
  protected void transform() throws Exception {
    // Phase 0: strategy interfaces + globally-read field keys.
    Set<String> strategyIfaces = new HashSet<>();
    Set<String> readFields = new HashSet<>();
    for (ClassWrapper cw : scopedClasses()) {
      ClassNode cn = cw.classNode();
      if ((cn.access & Opcodes.ACC_INTERFACE) != 0 && isStrategyIface(cn)) {
        strategyIfaces.add(cn.name);
      }
      for (MethodNode mn : cn.methods) {
        if (mn.instructions == null) continue;
        for (AbstractInsnNode in : mn.instructions) {
          if (in.getOpcode() == Opcodes.GETFIELD || in.getOpcode() == Opcodes.GETSTATIC) {
            FieldInsnNode fi = (FieldInsnNode) in;
            readFields.add(fi.owner + "." + fi.name);
          }
        }
      }
    }

    // Phase 1: remove dead strategy fields + their init blocks.
    for (ClassWrapper cw : scopedClasses()) {
      ClassNode cn = cw.classNode();
      Set<String> deadNames = new HashSet<>();
      for (FieldNode f : cn.fields) {
        if (Type.getType(f.desc).getSort() != Type.OBJECT) continue;
        String fieldType = Type.getType(f.desc).getInternalName();
        if (strategyIfaces.contains(fieldType) && !readFields.contains(cn.name + "." + f.name)) {
          deadNames.add(f.name);
        }
      }
      if (deadNames.isEmpty()) continue;
      for (MethodNode mn : cn.methods) {
        if (mn.instructions == null || mn.instructions.size() == 0) continue;
        try {
          removeInit(cn, mn, deadNames);
        } catch (Throwable t) {
          // leave this method untouched on anything unexpected
        }
      }
      cn.fields.removeIf(f -> deadNames.contains(f.name));
      markChange();
    }
  }

  private boolean isStrategyIface(ClassNode cn) {
    if (cn.methods.isEmpty()) return false;
    int real = 0;
    for (MethodNode m : cn.methods) {
      if (m.name.equals("<clinit>")) continue;
      Type[] a = Type.getArgumentTypes(m.desc);
      Type r = Type.getReturnType(m.desc);
      if (a.length != 2 || !isPrim(a[0]) || a[1].getSort() != Type.INT || !isPrim(r)) return false;
      real++;
    }
    return real >= 2;
  }

  private static boolean isPrim(Type t) {
    int s = t.getSort();
    return s >= Type.BOOLEAN && s <= Type.DOUBLE;
  }

  /** Remove init blocks that assign a dead strategy field. Re-scans after each
   *  removal so a method with several strategy fields is fully cleaned. */
  private void removeInit(ClassNode cn, MethodNode mn, Set<String> deadNames) {
    boolean changed = true;
    while (changed) {
      changed = false;
      // 1) Random+switch blocks whose cases all putfield a dead strategy field.
      for (AbstractInsnNode in : mn.instructions.toArray()) {
        if (!(in instanceof TypeInsnNode tn) || in.getOpcode() != Opcodes.NEW) continue;
        if (!tn.desc.equals("java/util/Random")) continue;
        AbstractInsnNode sw = nextSwitch(in);
        if (sw == null) continue;
        Set<AbstractInsnNode> targets = switchTargets(sw);
        AbstractInsnNode lastPut = null;
        boolean allDead = !targets.isEmpty();
        for (AbstractInsnNode t : targets) {
          AbstractInsnNode put = findPutfield(t, cn, deadNames);
          if (put == null) { allDead = false; break; }
          if (lastPut == null || after(lastPut, put)) lastPut = put;
        }
        if (!allDead || lastPut == null) continue;
        AbstractInsnNode start = prevAload0(in);
        if (start == null) continue;
        removeRange(mn, start, lastPut);
        changed = true;
        break;
      }
      if (changed) continue;
      // 2) plain sequences: aload_0; new Impl; dup; invokespecial; putfield dead.
      for (AbstractInsnNode in : mn.instructions.toArray()) {
        if (in.getOpcode() != Opcodes.PUTFIELD) continue;
        FieldInsnNode fi = (FieldInsnNode) in;
        if (!fi.owner.equals(cn.name) || !deadNames.contains(fi.name)) continue;
        AbstractInsnNode start = prevAload0(in);
        if (start != null && withinShort(start, in)) {
          removeRange(mn, start, in);
          changed = true;
          break;
        }
      }
    }
  }

  private static AbstractInsnNode nextSwitch(AbstractInsnNode from) {
    int guard = 0;
    for (AbstractInsnNode in = from; in != null && guard < 20; in = in.getNext(), guard++) {
      int op = in.getOpcode();
      if (op == Opcodes.TABLESWITCH || op == Opcodes.LOOKUPSWITCH) return in;
    }
    return null;
  }

  private static Set<AbstractInsnNode> switchTargets(AbstractInsnNode sw) {
    Set<AbstractInsnNode> t = new HashSet<>();
    if (sw instanceof TableSwitchInsnNode ts) t.addAll(ts.labels);
    else if (sw instanceof LookupSwitchInsnNode ls) t.addAll(ls.labels);
    return t;
  }

  private static AbstractInsnNode findPutfield(AbstractInsnNode start, ClassNode cn, Set<String> dead) {
    int guard = 0;
    for (AbstractInsnNode in = start; in != null && guard < 12; in = in.getNext(), guard++) {
      int op = in.getOpcode();
      if (op == Opcodes.PUTFIELD) {
        FieldInsnNode fi = (FieldInsnNode) in;
        return (fi.owner.equals(cn.name) && dead.contains(fi.name)) ? in : null;
      }
      if (op >= Opcodes.IRETURN && op <= Opcodes.RETURN) return null;
    }
    return null;
  }

  private static AbstractInsnNode prevAload0(AbstractInsnNode from) {
    int guard = 0;
    for (AbstractInsnNode in = from.getPrevious(); in != null && guard < 8; in = in.getPrevious(), guard++) {
      int op = in.getOpcode();
      if (op == Opcodes.ALOAD && ((VarInsnNode) in).var == 0) return in;
      if (op == Opcodes.PUTFIELD || op == Opcodes.RETURN) return null; // left the setup
    }
    return null;
  }

  private static boolean after(AbstractInsnNode a, AbstractInsnNode b) {
    for (AbstractInsnNode in = a; in != null; in = in.getNext()) if (in == b) return true;
    return false;
  }

  private static boolean withinShort(AbstractInsnNode a, AbstractInsnNode b) {
    int n = 0;
    for (AbstractInsnNode in = a; in != null && n < 10; in = in.getNext(), n++) if (in == b) return true;
    return false;
  }

  private void removeRange(MethodNode mn, AbstractInsnNode start, AbstractInsnNode end) {
    AbstractInsnNode cur = start;
    while (cur != null) {
      AbstractInsnNode next = cur.getNext();
      mn.instructions.remove(cur);
      if (cur == end) break;
      cur = next;
    }
  }
}
