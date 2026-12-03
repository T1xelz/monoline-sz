package sz.remapper.model

import sz.remapper.analysis.CodecProgram

/**
 * How a logical field is physically reached in one concrete class body.
 *
 * The obfuscator moves a random subset of each class's fields into a "holder" object:
 * the owner keeps a reference to a holder interface, and reads go through
 * `holder.get(a, b)` where the pair `(a, b)` selects the slot. The holder implementation
 * stores the slot in one of its own fields, optionally passed through a number codec.
 */
sealed interface FieldPath {
    /**
     * Identity of the physical storage. Getter and setter calls of the same holder slot
     * use different `(a, b)` pairs that mix to the same slot key, so paths are compared
     * by storage, not by the call keys.
     */
    val storage: String

    /** Field declared directly on [owner]. */
    data class Direct(
        val owner: String,
        val name: String,
        val desc: String,
        val isStatic: Boolean,
    ) : FieldPath {
        override val storage: String get() = "$owner.$name:$desc"
    }

    /** Field stored in a holder object referenced by [holderField] of [owner]. */
    data class Virtual(
        val owner: String,
        val holderField: String,
        val holderFieldDesc: String,
        val holderFieldStatic: Boolean,
        /** Holder interface type of [holderField]. */
        val holderInterface: String,
        /** Interface getter used for the read, e.g. `finally(II)L…;`. */
        val getterName: String,
        val getterDesc: String,
        /** Interface setter for the same slot, if one exists. */
        val setterName: String?,
        val setterDesc: String?,
        /**
         * Keys passed by the call this path was read from. Getter and setter calls of
         * one slot usually pass different pairs; both mix to [slotKey].
         */
        val keyA: Int,
        val keyB: Int,
        /** The mixed key the implementation switches on. */
        val slotKey: Int?,
        /** Only implementation of [holderInterface]. */
        val implClass: String,
        val implField: String,
        val implFieldDesc: String,
        /** Non-null when the stored value is encoded (primitives). */
        val codec: Codec?,
    ) : FieldPath {
        override val storage: String get() = "$owner.$holderField:$holderFieldDesc -> $implClass.$implField:$implFieldDesc"
    }

    /**
     * Number codec used by a holder for primitive slots. The implementation keeps the
     * codec in [field] and calls [decodeName] with the stored value and the slot key.
     * The concrete codec class is chosen at random in the holder constructor among [impls].
     */
    data class Codec(
        val field: String,
        val fieldDesc: String,
        val decodeOwner: String,
        val decodeName: String,
        val decodeDesc: String,
        val impls: List<String>,
        /** Decode program per codec implementation class; filled from the verified codec catalog. */
        val decoders: Map<String, CodecProgram> = emptyMap(),
    )
}
