package sz.remapper.model

import sz.remapper.analysis.CodecProgram

/**
 * One machine-readable step of reading a value. A [FieldPath] expands to a short list:
 * start from the current object (or nothing, for [GetStatic]) and apply the ops in order;
 * each op yields the object the next op reads from.
 *
 * [owner] is always the class that declares the field, as JNI `GetFieldID` expects.
 */
sealed interface AccessOp {
    val owner: String
    val name: String
    val desc: String

    /** `value = owner.name` (static). */
    data class GetStatic(override val owner: String, override val name: String, override val desc: String) : AccessOp

    /** `value = current.name`. */
    data class GetField(override val owner: String, override val name: String, override val desc: String) : AccessOp

    /**
     * `value = decode(current.name, key)`: the stored field is encoded by a codec object
     * kept in [codecField] of the same object. The codec's class is picked at random when
     * the holder is created, so read that field, take the object's class name and run the
     * matching program from [decoders] - no Java call needed.
     */
    data class GetEncodedField(
        override val owner: String,
        override val name: String,
        override val desc: String,
        val codecField: String,
        val codecDesc: String,
        val decodeOwner: String,
        val decodeName: String,
        val decodeDesc: String,
        val key: Int,
        /** Decode program per runtime class of the codec object (read [codecField], take its class name). */
        val decoders: Map<String, CodecProgram>,
    ) : AccessOp
}

/** Expands a physical path into ops. */
fun FieldPath.ops(): List<AccessOp> = when (this) {
    is FieldPath.Direct -> listOf(
        if (isStatic) AccessOp.GetStatic(owner, name, desc) else AccessOp.GetField(owner, name, desc),
    )
    is FieldPath.Virtual -> {
        val first = if (holderFieldStatic) AccessOp.GetStatic(owner, holderField, holderFieldDesc)
        else AccessOp.GetField(owner, holderField, holderFieldDesc)
        val c = codec
        val second = if (c == null) AccessOp.GetField(implClass, implField, implFieldDesc)
        else AccessOp.GetEncodedField(
            implClass, implField, implFieldDesc,
            c.field, c.fieldDesc, c.decodeOwner, c.decodeName, c.decodeDesc,
            slotKey ?: error("encoded slot without key: $this"),
            c.decoders,
        )
        listOf(first, second)
    }
}
