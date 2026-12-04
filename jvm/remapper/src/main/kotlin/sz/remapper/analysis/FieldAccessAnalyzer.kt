package sz.remapper.analysis

import org.objectweb.asm.Opcodes.*
import org.objectweb.asm.Type
import org.objectweb.asm.tree.AbstractInsnNode
import org.objectweb.asm.tree.ClassNode
import org.objectweb.asm.tree.FieldInsnNode
import org.objectweb.asm.tree.MethodInsnNode
import org.objectweb.asm.tree.MethodNode
import org.objectweb.asm.tree.analysis.Analyzer
import org.objectweb.asm.tree.analysis.Frame
import org.objectweb.asm.tree.analysis.SourceInterpreter
import org.objectweb.asm.tree.analysis.SourceValue
import sz.remapper.asm.intConst
import sz.remapper.asm.isInterface
import sz.remapper.asm.isStatic
import sz.remapper.asm.method
import sz.remapper.asm.nextReal
import sz.remapper.asm.realInsns
import sz.remapper.model.FieldPath
import sz.remapper.pool.ClassEntry
import sz.remapper.pool.ClassIndex
import sz.remapper.pool.MethodSite
import java.util.concurrent.ConcurrentHashMap

/** A logical field access found in code. */
data class FieldAccess(val insn: AbstractInsnNode, val path: FieldPath, val isWrite: Boolean)

/**
 * Turns bytecode into logical field accesses, seeing through holder indirection.
 *
 * Every conclusion is checked structurally: a holder must be an interface made only of
 * `(II)T` getters and `(IIT)V` setters with exactly one implementation, keys must be
 * constants, and the implementation branch must touch exactly one storage field.
 * Anything else is reported as no access rather than guessed.
 */
class FieldAccessAnalyzer(private val index: ClassIndex) {
    private val holderCache = ConcurrentHashMap<String, Boolean>()
    private val frameCache = ConcurrentHashMap<MethodSite, Array<Frame<SourceValue>?>>()

    fun isHolderInterface(name: String): Boolean = holderCache.getOrPut(name) {
        val cn = index.pool.any(name)?.node ?: return@getOrPut false
        if (!cn.isInterface() || cn.methods.isEmpty() || index.pool.isFamily(name)) return@getOrPut false
        val shapeOk = cn.methods.all { m ->
            val t = Type.getMethodType(m.desc)
            val a = t.argumentTypes
            m.access and ACC_ABSTRACT != 0 && a.size >= 2 && a[0] == Type.INT_TYPE && a[1] == Type.INT_TYPE &&
                ((a.size == 2 && t.returnType != Type.VOID_TYPE) || (a.size == 3 && t.returnType == Type.VOID_TYPE))
        }
        shapeOk && index.directImplementers(name).size == 1
    }

    fun holderImpl(holder: String): ClassNode? =
        index.directImplementers(holder).singleOrNull()?.let { index.pool.any(it)?.node }

    /** All logical field reads and writes in [site]. */
    fun accesses(site: MethodSite): List<FieldAccess> {
        val frames = frames(site) ?: return emptyList()
        val insns = site.method.instructions
        val out = ArrayList<FieldAccess>()
        for (i in 0 until insns.size()) {
            val insn = insns[i]
            val frame = frames[i] ?: continue
            when (insn) {
                is FieldInsnNode -> {
                    if (isHolderInterface(Type.getType(insn.desc).let { if (it.sort == Type.OBJECT) it.internalName else "" })) continue
                    val static = insn.opcode == GETSTATIC || insn.opcode == PUTSTATIC
                    val write = insn.opcode == PUTFIELD || insn.opcode == PUTSTATIC
                    out += FieldAccess(insn, FieldPath.Direct(insn.owner, insn.name, insn.desc, static), write)
                }
                is MethodInsnNode -> holderAccess(insn, frame)?.let(out::add)
            }
        }
        return out
    }

    /**
     * The field a getter returns: the method must end by returning a value that comes
     * from exactly one logical field read.
     */
    fun returnedField(site: MethodSite): FieldPath? {
        val frames = frames(site) ?: return null
        val insns = site.method.instructions
        val results = HashSet<FieldPath>()
        for (i in 0 until insns.size()) {
            val insn = insns[i]
            if (insn.opcode !in IRETURN..ARETURN) continue
            val frame = frames[i] ?: continue
            val src = frame.getStack(frame.stackSize - 1).insns.singleOrNull() ?: return null
            val acc = accessAt(site, src, frames) ?: return null
            if (acc.isWrite) return null
            results += acc.path
        }
        return results.singleOrNull()
    }

    /** The field a setter stores its single argument into. */
    fun assignedField(site: MethodSite): FieldPath? {
        val writes = accesses(site).filter { it.isWrite }.map { it.path }.distinct()
        return writes.singleOrNull()
    }

    private fun accessAt(site: MethodSite, insn: AbstractInsnNode, frames: Array<Frame<SourceValue>?>): FieldAccess? {
        val i = site.method.instructions.indexOf(insn)
        val frame = frames[i] ?: return null
        return when (insn) {
            is FieldInsnNode -> if (insn.opcode == GETFIELD || insn.opcode == GETSTATIC)
                FieldAccess(insn, FieldPath.Direct(insn.owner, insn.name, insn.desc, insn.opcode == GETSTATIC), false) else null
            is MethodInsnNode -> holderAccess(insn, frame)
            else -> null
        }
    }

    private fun holderAccess(call: MethodInsnNode, frame: Frame<SourceValue>): FieldAccess? {
        if (call.opcode != INVOKEINTERFACE || !isHolderInterface(call.owner)) return null
        val args = Type.getArgumentTypes(call.desc)
        val isWrite = args.size == 3
        val base = frame.stackSize - args.size - 1
        val recv = frame.getStack(base).insns.singleOrNull() as? FieldInsnNode ?: return null
        if (recv.opcode != GETFIELD && recv.opcode != GETSTATIC) return null
        val a = frame.getStack(base + 1).insns.singleOrNull()?.intConst() ?: return null
        val b = frame.getStack(base + 2).insns.singleOrNull()?.intConst() ?: return null
        val path = resolveSlot(recv, call.owner, call.name, call.desc, a, b) ?: return null
        return FieldAccess(call, path, isWrite)
    }

    /** Resolves holder slot `(a, b)` reached through [call] into a [FieldPath.Virtual]. */
    fun resolveSlot(recv: FieldInsnNode, holder: String, name: String, desc: String, a: Int, b: Int): FieldPath.Virtual? {
        val impl = holderImpl(holder) ?: return null
        val isWrite = Type.getReturnType(desc) == Type.VOID_TYPE
        val valueType = if (isWrite) Type.getArgumentTypes(desc)[2] else Type.getReturnType(desc)
        val getterDesc = Type.getMethodDescriptor(valueType, Type.INT_TYPE, Type.INT_TYPE)
        val setterDesc = Type.getMethodDescriptor(Type.VOID_TYPE, Type.INT_TYPE, Type.INT_TYPE, valueType)

        val holderNode = index.pool.any(holder)!!.node
        val getters = holderNode.methods.filter { it.desc == getterDesc }
        val setters = holderNode.methods.filter { it.desc == setterDesc }

        val slots = (getters.map { it to false } + setters.map { it to true }).mapNotNull { (m, w) ->
            val implMethod = impl.method(m.name, m.desc) ?: return@mapNotNull null
            slotOf(impl, implMethod, a, b, w)?.let { Triple(m, w, it) }
        }
        // The slot named by the call itself must resolve.
        val own = slots.firstOrNull { it.first.name == name && it.first.desc == desc } ?: return null
        val storage = own.third
        val getter = slots.filter { !it.second && it.third.field == storage.field }.map { it.first }.singleOrNull()
        val setter = slots.filter { it.second && it.third.field == storage.field }.map { it.first }.singleOrNull()
        if (getter == null) return null

        return FieldPath.Virtual(
            owner = recv.owner,
            holderField = recv.name,
            holderFieldDesc = recv.desc,
            holderFieldStatic = recv.opcode == GETSTATIC,
            holderInterface = holder,
            getterName = getter.name,
            getterDesc = getter.desc,
            setterName = setter?.name,
            setterDesc = setter?.desc,
            keyA = a,
            keyB = b,
            slotKey = storage.key,
            implClass = impl.name,
            implField = storage.field,
            implFieldDesc = storage.fieldDesc,
            codec = storage.codec,
        )
    }

    private class Slot(val field: String, val fieldDesc: String, val key: Int?, val codec: FieldPath.Codec?)

    /**
     * Reads the implementation branch for key `(a, b)`.
     * Getter branch: `return this.f` or `return this.codec.decode(this.f, key)`.
     * Setter branch: `this.f = v` or `this.f = this.codec.encode(v, key)`.
     */
    private fun slotOf(impl: ClassNode, m: MethodNode, a: Int, b: Int, isWrite: Boolean): Slot? {
        if (m.isStatic()) return null
        val r = IntEvaluator.evaluateFirstSwitch(m, mapOf(1 to a, 2 to b)) ?: return null
        if (r.isDefault) return null
        val body = ArrayList<AbstractInsnNode>()
        var cur: AbstractInsnNode? = r.body
        if (cur != null && (cur.opcode < 0 || cur.opcode == NOP)) cur = cur.nextReal()
        while (cur != null) {
            body += cur
            if (cur.opcode in IRETURN..RETURN || cur.opcode == ATHROW || cur.opcode == GOTO) break
            cur = cur.nextReal()
        }
        val own = body.filterIsInstance<FieldInsnNode>().filter { it.owner == impl.name }
        val storageOp = if (isWrite) PUTFIELD else GETFIELD
        val stores = own.filter { it.opcode == storageOp && !isCodecType(it.desc) }.distinctBy { it.name }
        val storage = stores.singleOrNull() ?: return null
        if (isWrite && own.any { it.opcode == PUTFIELD && it.name != storage.name }) return null

        val codecRead = own.singleOrNull { it.opcode == GETFIELD && isCodecType(it.desc) }
        val codec = codecRead?.let { cf ->
            val codecType = Type.getType(cf.desc).internalName
            val call = body.filterIsInstance<MethodInsnNode>().singleOrNull { it.owner == codecType } ?: return null
            val decode = if (isWrite) null else call
            FieldPath.Codec(
                field = cf.name,
                fieldDesc = cf.desc,
                decodeOwner = codecType,
                decodeName = decode?.name ?: call.name,
                decodeDesc = decode?.desc ?: call.desc,
                impls = (index.directImplementers(codecType) + index.directSubclasses(codecType)).sorted(),
            )
        }
        return Slot(storage.name, storage.desc, r.key, codec)
    }

    /** A codec field is an object field whose type has several implementations and is not a holder. */
    private fun isCodecType(desc: String): Boolean {
        val t = Type.getType(desc)
        if (t.sort != Type.OBJECT) return false
        val name = t.internalName
        if (isHolderInterface(name)) return false
        val cn = index.pool.any(name)?.node ?: return false
        val impls = index.directImplementers(name).size + index.directSubclasses(name).size
        return (cn.isInterface() || cn.access and ACC_ABSTRACT != 0) && impls >= 2 &&
            cn.methods.any { m -> Type.getArgumentTypes(m.desc).lastOrNull() == Type.INT_TYPE }
    }

    private fun frames(site: MethodSite): Array<Frame<SourceValue>?>? {
        frameCache[site]?.let { return it }
        if (site.method.instructions.size() == 0) return null
        return try {
            Analyzer(SourceInterpreter()).analyze(site.owner, site.method).also { frameCache[site] = it }
        } catch (_: Exception) {
            null
        }
    }

    fun clearCache() = frameCache.clear()

    companion object {
        fun site(entry: ClassEntry, name: String, desc: String): MethodSite? =
            entry.node.method(name, desc)?.let { MethodSite(entry, it) }

        /** Real instruction count; handy for "trivial accessor" checks. */
        fun size(m: MethodNode): Int = m.realInsns().size
    }
}
