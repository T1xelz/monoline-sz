package uwu.narumi.deobfuscator.core.other.impl.stalzone;

import java.util.ArrayDeque;
import java.util.Deque;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FieldInsnNode;
import org.objectweb.asm.tree.FieldNode;
import org.objectweb.asm.tree.InsnList;
import org.objectweb.asm.tree.IntInsnNode;
import org.objectweb.asm.tree.LdcInsnNode;
import org.objectweb.asm.tree.LookupSwitchInsnNode;
import org.objectweb.asm.tree.MethodInsnNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.TableSwitchInsnNode;
import org.objectweb.asm.tree.TypeInsnNode;
import org.objectweb.asm.tree.VarInsnNode;
import org.objectweb.asm.tree.analysis.OriginalSourceValue;

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.asm.InsnContext;
import uwu.narumi.deobfuscator.api.asm.MethodContext;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * STALZONE field-accessor de-indirection.
 *
 * The obfuscator replaces every field get/set with a call through a per-struct
 * interface. Each struct class implements an interface of methods shaped
 * {@code (II)R} (getter) and {@code (IIR)V} (setter). The two int arguments are
 * magic keys: the method computes {@code n7 = (n + C1 - C2) ^ (n2 + C3 - C4)}
 * (constants baked per method; intermediate junk stores/loads and nops are
 * present) then {@code switch(n7)} selects a {@code getfield}/{@code putfield}
 * of a field of {@code this}. So a read like
 *
 *   this.catch.protected(1688130259, 1306245080)
 *
 * is really {@code ((43565) this.catch).extends}. This transformer resolves the
 * key pair at every constant-argument call site and rewrites the call to a
 * direct {@code GETFIELD}/{@code PUTFIELD}, widening the target field to public
 * and inserting a {@code CHECKCAST} to the concrete owner when needed.
 *
 * Pair it with {@code UniversalNumberTransformer} (folds the key arithmetic that
 * survives elsewhere) and run a general flow/dead-code pass afterwards. The int
 * fields reached through the random "number strategy" object ({@code this.else})
 * are left as a {@code getfield} + strategy call; a separate transformer handles
 * that layer.
 *
 * Only call sites whose two int keys resolve to compile-time constants (via the
 * analyzer's {@link OriginalSourceValue}) and whose concrete struct type is known
 * are rewritten; everything else is left untouched, so the pass is safe to rerun.
 */
public class FieldAccessorInlineTransformer extends Transformer {

  /** One resolved accessor method: its switch cases and whether it is a setter. */
  private static final class Accessor {
    final MethodNode method;         // the accessor method body (for the n7 interpreter)
    final boolean setter;            // putfield vs getfield
    final Map<Integer, FieldNode> cases = new HashMap<>(); // n7 -> target field

    Accessor(MethodNode method, boolean setter) {
      this.method = method;
      this.setter = setter;
    }
  }

  // ownerInternalName -> (methodName+methodDesc -> Accessor)
  private final Map<String, Map<String, Accessor>> accessors = new HashMap<>();
  // interface internal name -> sole implementor internal name (1:1 structs)
  private final Map<String, String> singleImpl = new HashMap<>();
  // internal name -> ClassNode
  private final Map<String, ClassNode> classByName = new HashMap<>();
  // fields we widened to public (dedupe)
  private final Map<String, Boolean> widened = new HashMap<>();

  @Override
  protected void transform() throws Exception {
    List<ClassWrapper> classes = scopedClasses();

    // Phase 0: index classes, single-implementor interfaces, and accessor methods.
    Map<String, Integer> implCount = new HashMap<>();
    Map<String, String> firstImpl = new HashMap<>();
    for (ClassWrapper cw : classes) {
      ClassNode cn = cw.classNode();
      classByName.put(cn.name, cn);
      for (String itf : cn.interfaces) {
        implCount.merge(itf, 1, Integer::sum);
        firstImpl.putIfAbsent(itf, cn.name);
      }
    }
    for (Map.Entry<String, Integer> e : implCount.entrySet()) {
      if (e.getValue() == 1) singleImpl.put(e.getKey(), firstImpl.get(e.getKey()));
    }
    for (ClassWrapper cw : classes) {
      ClassNode cn = cw.classNode();
      Map<String, Accessor> perClass = null;
      for (MethodNode mn : cn.methods) {
        Accessor acc = detectAccessor(cn, mn);
        if (acc == null) continue;
        if (perClass == null) perClass = accessors.computeIfAbsent(cn.name, k -> new HashMap<>());
        perClass.put(mn.name + mn.desc, acc);
      }
    }

    // Phase 1: rewrite constant-key call sites.
    for (ClassWrapper cw : classes) {
      rewriteClass(cw);
    }
  }

  // ---- accessor detection -------------------------------------------------

  /** A method is an accessor iff desc starts with (II, it has a single
   *  lookup/table switch on an int computed purely from the two params, and each
   *  case leads to a getfield (getter) or putfield (setter) of a field of cn. */
  private Accessor detectAccessor(ClassNode cn, MethodNode mn) {
    if (mn.instructions == null || mn.instructions.size() == 0) return null;
    if (!mn.desc.startsWith("(II")) return null;
    boolean setter = Type.getReturnType(mn.desc).getSort() == Type.VOID;

    AbstractInsnNode sw = null;
    for (AbstractInsnNode in = mn.instructions.getFirst(); in != null; in = in.getNext()) {
      int op = in.getOpcode();
      if (op == Opcodes.LOOKUPSWITCH || op == Opcodes.TABLESWITCH) { sw = in; break; }
    }
    if (sw == null) return null;

    Accessor acc = new Accessor(mn, setter);
    List<Integer> keys;
    List<?> labels;
    if (sw instanceof LookupSwitchInsnNode ls) {
      keys = ls.keys;
      labels = ls.labels;
    } else {
      TableSwitchInsnNode ts = (TableSwitchInsnNode) sw;
      keys = new java.util.ArrayList<>();
      for (int k = ts.min; k <= ts.max; k++) keys.add(k);
      labels = ts.labels;
    }
    for (int i = 0; i < keys.size(); i++) {
      AbstractInsnNode target = (AbstractInsnNode) labels.get(i);
      FieldNode f = fieldAtCase(cn, target, setter);
      if (f != null) acc.cases.put(keys.get(i), f);
    }
    return acc.cases.isEmpty() ? null : acc;
  }

  /** Walk a case block. Only accept DIRECT accessors (no INVOKE between the start
   *  and the field op/return): a plain getfield-then-return (getter) or
   *  load-param-then-putfield (setter) of a field of cn. Delegating accessors
   *  (field value flows through a strategy encode/decode call) return null so they
   *  are left for the number-strategy transformer; inlining them to a raw
   *  getfield/putfield would read/write the ENCODED value. */
  private FieldNode fieldAtCase(ClassNode cn, AbstractInsnNode start, boolean setter) {
    FieldNode found = null;
    for (AbstractInsnNode in = start; in != null; in = in.getNext()) {
      int op = in.getOpcode();
      if (op == -1 || op == Opcodes.NOP) continue;
      if (op == Opcodes.INVOKEVIRTUAL || op == Opcodes.INVOKEINTERFACE
          || op == Opcodes.INVOKESPECIAL || op == Opcodes.INVOKESTATIC
          || op == Opcodes.INVOKEDYNAMIC) {
        return null; // delegating -> not a direct accessor
      }
      if (op == Opcodes.GETFIELD || op == Opcodes.PUTFIELD) {
        FieldInsnNode fi = (FieldInsnNode) in;
        if (fi.owner.equals(cn.name)) {
          FieldNode f = findField(cn, fi.name, fi.desc);
          if (op == Opcodes.PUTFIELD && setter && found == null) found = f;
          if (op == Opcodes.GETFIELD && !setter && found == null) found = f;
        }
      }
      if (op == Opcodes.IRETURN || op == Opcodes.ARETURN || op == Opcodes.LRETURN
          || op == Opcodes.FRETURN || op == Opcodes.DRETURN || op == Opcodes.RETURN) {
        return found;
      }
    }
    return found;
  }

  private FieldNode findField(ClassNode cn, String name, String desc) {
    for (FieldNode f : cn.fields) if (f.name.equals(name) && f.desc.equals(desc)) return f;
    return null;
  }

  // ---- n7 interpreter -----------------------------------------------------

  /** Evaluate the accessor's key arithmetic with n=k1, n2=k2, up to the switch,
   *  and return the computed switch value. Supports the straight-line integer ops
   *  the obfuscator emits (loads/stores of params and temp locals, int consts,
   *  add/sub/mul/xor/and/or/shifts/neg, nop, goto). */
  private static Integer evalKey(MethodNode mn, int k1, int k2) {
    Map<Integer, Integer> locals = new HashMap<>();
    locals.put(1, k1);
    locals.put(2, k2);
    Deque<Integer> st = new ArrayDeque<>();
    for (AbstractInsnNode in = mn.instructions.getFirst(); in != null; in = in.getNext()) {
      int op = in.getOpcode();
      switch (op) {
        case -1: case Opcodes.NOP: case Opcodes.GOTO: break; // labels/frames/lines/goto
        case Opcodes.ILOAD: st.push(locals.getOrDefault(((VarInsnNode) in).var, 0)); break;
        case Opcodes.ISTORE: locals.put(((VarInsnNode) in).var, st.pop()); break;
        case Opcodes.ICONST_M1: st.push(-1); break;
        case Opcodes.ICONST_0: st.push(0); break;
        case Opcodes.ICONST_1: st.push(1); break;
        case Opcodes.ICONST_2: st.push(2); break;
        case Opcodes.ICONST_3: st.push(3); break;
        case Opcodes.ICONST_4: st.push(4); break;
        case Opcodes.ICONST_5: st.push(5); break;
        case Opcodes.BIPUSH: case Opcodes.SIPUSH: st.push(((IntInsnNode) in).operand); break;
        case Opcodes.LDC:
          Object c = ((LdcInsnNode) in).cst;
          if (!(c instanceof Integer)) return null;
          st.push((Integer) c); break;
        case Opcodes.IADD: { int b = st.pop(), a = st.pop(); st.push(a + b); break; }
        case Opcodes.ISUB: { int b = st.pop(), a = st.pop(); st.push(a - b); break; }
        case Opcodes.IMUL: { int b = st.pop(), a = st.pop(); st.push(a * b); break; }
        case Opcodes.IXOR: { int b = st.pop(), a = st.pop(); st.push(a ^ b); break; }
        case Opcodes.IAND: { int b = st.pop(), a = st.pop(); st.push(a & b); break; }
        case Opcodes.IOR:  { int b = st.pop(), a = st.pop(); st.push(a | b); break; }
        case Opcodes.ISHL: { int b = st.pop(), a = st.pop(); st.push(a << (b & 31)); break; }
        case Opcodes.ISHR: { int b = st.pop(), a = st.pop(); st.push(a >> (b & 31)); break; }
        case Opcodes.IUSHR:{ int b = st.pop(), a = st.pop(); st.push(a >>> (b & 31)); break; }
        case Opcodes.INEG: st.push(-st.pop()); break;
        case Opcodes.LOOKUPSWITCH:
        case Opcodes.TABLESWITCH:
          return st.isEmpty() ? null : st.peek();
        default:
          return null; // unexpected op -> not a clean key method
      }
    }
    return null;
  }

  // ---- call-site rewrite --------------------------------------------------

  private void rewriteClass(ClassWrapper cw) {
    ClassNode cn = cw.classNode();
    for (MethodNode mn : cn.methods) {
      if (mn.instructions == null || mn.instructions.size() == 0) continue;
      try {
        rewriteMethod(cw, cn, mn);
      } catch (Throwable t) {
        // Many methods carry approximate/broken bytecode from the archive decoder;
        // frame analysis throws on those. Skip them instead of aborting the pass.
      }
    }
  }

  private void rewriteMethod(ClassWrapper cw, ClassNode cn, MethodNode mn) {
    {
      MethodContext ctx = MethodContext.of(cw, mn);
      // snapshot: rewriting mutates the list
      for (AbstractInsnNode insn : mn.instructions.toArray()) {
        if (!(insn instanceof MethodInsnNode call)) continue;
        if (call.getOpcode() != Opcodes.INVOKEINTERFACE
            && call.getOpcode() != Opcodes.INVOKEVIRTUAL) continue;
        if (!call.desc.startsWith("(II")) continue;

        String concrete = resolveConcrete(call, ctx, insn);
        if (concrete == null) continue;
        Map<String, Accessor> perClass = accessors.get(concrete);
        if (perClass == null) continue;
        Accessor acc = perClass.get(call.name + call.desc);
        if (acc == null) continue;

        InsnContext ic = ctx.at(insn);
        if (ic.frame() == null) continue;
        int size = ic.frame().getStackSize();
        // stack (getter): .. recv, k1, k2  ; (setter): .. recv, k1, k2, val
        int k2slot = acc.setter ? size - 2 : size - 1;
        int k1slot = acc.setter ? size - 3 : size - 2;
        Integer k1 = constInt(ic, k1slot);
        Integer k2 = constInt(ic, k2slot);
        if (k1 == null || k2 == null) continue;

        Integer n7 = evalKey(acc.method, k1, k2);
        if (n7 == null) continue;
        FieldNode field = acc.cases.get(n7);
        if (field == null) continue;

        // delete the two constant key producers
        AbstractInsnNode p1, p2;
        try {
          p1 = ic.frame().getStack(k1slot).originalSource.getProducer();
          p2 = ic.frame().getStack(k2slot).originalSource.getProducer();
        } catch (Exception e) {
          continue; // merged/multi producers -> leave this call site alone
        }
        if (p1 == p2 || p1 == call || p2 == call) continue;
        InsnList list = mn.instructions;
        // CHECKCAST concrete goes before the first key producer (right after recv)
        AbstractInsnNode firstKey = beforeOf(p1, p2);
        if (!cn.name.equals(concrete)) {
          list.insertBefore(firstKey, new TypeInsnNode(Opcodes.CHECKCAST, concrete));
        }
        list.remove(p1);
        list.remove(p2);
        FieldInsnNode direct = new FieldInsnNode(
            acc.setter ? Opcodes.PUTFIELD : Opcodes.GETFIELD, concrete, field.name, field.desc);
        list.set(call, direct);

        widenPublic(concrete, field);
        markChange();
      }
    }
  }

  /** Concrete struct type at the call site: the single implementor of the called
   *  interface, else the receiver producer (NEW type, or a getfield/field whose
   *  desc is a concrete struct class), else null. */
  private String resolveConcrete(MethodInsnNode call, MethodContext ctx, AbstractInsnNode insn) {
    if (accessors.containsKey(call.owner)) return call.owner; // already concrete
    String si = singleImpl.get(call.owner);
    if (si != null && accessors.containsKey(si)) return si;
    InsnContext ic = ctx.at(insn);
    if (ic.frame() == null) return null;
    int size = ic.frame().getStackSize();
    int recvSlot = call.desc.startsWith("(II") && Type.getReturnType(call.desc).getSort() == Type.VOID
        ? size - 4 : size - 3;
    if (recvSlot < 0) return null;
    AbstractInsnNode prod;
    try {
      prod = ic.frame().getStack(recvSlot).originalSource.getProducer();
    } catch (Exception e) {
      return null;
    }
    if (prod instanceof TypeInsnNode t && prod.getOpcode() == Opcodes.NEW
        && accessors.containsKey(t.desc)) return t.desc;
    if (prod instanceof FieldInsnNode fi && prod.getOpcode() == Opcodes.GETFIELD) {
      String owner = Type.getType(fi.desc).getSort() == Type.OBJECT
          ? Type.getType(fi.desc).getInternalName() : null;
      if (owner != null && accessors.containsKey(owner)) return owner;
      if (owner != null) { String s = singleImpl.get(owner); if (s != null) return s; }
    }
    return null;
  }

  private Integer constInt(InsnContext ic, int slot) {
    OriginalSourceValue v = ic.frame().getStack(slot).originalSource;
    if (v == null || v.getConstantValue() == null) return null;
    Object val = v.getConstantValue().value();
    return (val instanceof Integer) ? (Integer) val : null;
  }

  private static AbstractInsnNode beforeOf(AbstractInsnNode a, AbstractInsnNode b) {
    for (AbstractInsnNode in = a; in != null; in = in.getPrevious()) if (in == b) return b;
    return a; // a precedes b
  }

  private void widenPublic(String owner, FieldNode field) {
    if (widened.putIfAbsent(owner + "." + field.name, Boolean.TRUE) != null) return;
    field.access = (field.access & ~(Opcodes.ACC_PRIVATE | Opcodes.ACC_PROTECTED)) | Opcodes.ACC_PUBLIC;
    field.access &= ~Opcodes.ACC_FINAL; // putfield from outside <init> needs non-final
  }
}
