package sz.deobfuscator;

import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collection;
import java.util.List;

import javax.crypto.Cipher;
import javax.crypto.spec.SecretKeySpec;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.tree.AbstractInsnNode;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.FieldInsnNode;
import org.objectweb.asm.tree.IntInsnNode;
import org.objectweb.asm.tree.LdcInsnNode;
import org.objectweb.asm.tree.MethodNode;

/**
 * The game's string table: `strings.dat` and the class that decrypts it.
 *
 * One class of the game (the decryptor) reads `strings.dat`, decrypts it with
 * AES/ECB/PKCS5Padding and a 16-byte key built in its own bytecode, and stores
 * the strings in one of its static `String[]` fields. Every use of a string is
 * `getstatic <decryptor>.<field>; <push index>; aaload`.
 *
 * Nothing is hard-coded: the decryptor, its key and its field are found by
 * their bytecode, because names change with every client build and realm.
 */
public final class StringTable {
    public static final String CIPHER = "AES/ECB/PKCS5Padding";
    public static final String STRING_ARRAY = "[Ljava/lang/String;";

    private static final byte[] RESOURCE_MARK = "strings.dat".getBytes(StandardCharsets.UTF_8);

    private StringTable() {
    }

    /** The decryptor class, the static field holding the strings, and the key. */
    public record Decryptor(String owner, String field, byte[] key) {
        @Override
        public String toString() {
            return owner + "." + field;
        }
    }

    /** Constant-index reads `getstatic; <int>; aaload` and all reads of the field in one class. */
    public record Reads(int constant, int all) {
    }

    /**
     * The decryptor if this class loads `strings.dat` with AES, builds exactly one
     * 16-byte key and fills a `String[]` field of its own; otherwise null.
     */
    public static Decryptor inspect(ClassNode node) {
        boolean resource = false;
        boolean cipher = false;
        byte[] key = null;
        String field = null;

        for (MethodNode method : node.methods) {
            if (method.instructions == null) {
                continue;
            }

            for (AbstractInsnNode instruction : method.instructions) {
                if (instruction instanceof LdcInsnNode ldc && ldc.cst instanceof String text) {
                    resource |= text.endsWith("strings.dat");
                    cipher |= text.equals(CIPHER);
                } else if (instruction.getOpcode() == Opcodes.NEWARRAY && ((IntInsnNode) instruction).operand == Opcodes.T_BYTE) {
                    byte[] candidate = byteArrayLiteral(instruction);
                    if (candidate != null) {
                        // Two different keys: not the class we are looking for.
                        if (key != null && !Arrays.equals(key, candidate)) {
                            return null;
                        }
                        key = candidate;
                    }
                } else if (instruction.getOpcode() == Opcodes.PUTSTATIC) {
                    FieldInsnNode put = (FieldInsnNode) instruction;
                    if (put.owner.equals(node.name) && put.desc.equals(STRING_ARRAY)) {
                        field = put.name;
                    }
                }
            }
        }

        return resource && cipher && key != null && field != null ? new Decryptor(node.name, field, key) : null;
    }

    /**
     * The one decryptor among `classes`, or, when they hold none, among the
     * `libraries` (class file bytes): a variant jar has `strings.dat`, but its
     * decryptor is in the base jar.
     *
     * @throws IllegalStateException when there is no decryptor or more than one
     */
    public static Decryptor find(List<ClassNode> classes, Collection<byte[]> libraries) {
        List<Decryptor> found = new ArrayList<>();
        for (ClassNode node : classes) {
            Decryptor decryptor = inspect(node);
            if (decryptor != null) {
                found.add(decryptor);
            }
        }

        if (found.isEmpty()) {
            for (byte[] library : libraries) {
                if (!contains(library, RESOURCE_MARK)) {
                    continue;
                }
                ClassNode node = new ClassNode();
                new ClassReader(library).accept(node, ClassReader.SKIP_FRAMES);

                Decryptor decryptor = inspect(node);
                if (decryptor != null) {
                    found.add(decryptor);
                }
            }
        }

        if (found.size() != 1) {
            throw new IllegalStateException(found.size() + " classes decrypt strings.dat, expected one: " + found);
        }
        return found.getFirst();
    }

    /** Decrypt `strings.dat`: an int count, then that many strings in `DataInput.readUTF` form. */
    public static String[] decrypt(byte[] encrypted, byte[] key) throws GeneralSecurityException, IOException {
        Cipher cipher = Cipher.getInstance(CIPHER);
        cipher.init(Cipher.DECRYPT_MODE, new SecretKeySpec(key, "AES"));
        byte[] data = cipher.doFinal(encrypted);

        DataInputStream input = new DataInputStream(new ByteArrayInputStream(data));
        String[] strings = new String[input.readInt()];
        for (int index = 0; index < strings.length; index++) {
            strings[index] = input.readUTF(); // modified UTF-8, exactly how the game reads it
        }

        if (input.available() != 0) {
            throw new IOException("strings.dat has " + input.available() + " trailing bytes: wrong key?");
        }
        return strings;
    }

    /** The push of a constant-index read `getstatic F; <int>; aaload`, or null when `instruction` starts none. */
    public static AbstractInsnNode constantIndex(AbstractInsnNode instruction, Decryptor decryptor) {
        if (!isRead(instruction, decryptor)) {
            return null;
        }

        AbstractInsnNode push = nextReal(instruction);
        AbstractInsnNode load = push == null ? null : nextReal(push);
        boolean constant = push != null && intValue(push) != null && load != null && load.getOpcode() == Opcodes.AALOAD;
        return constant ? push : null;
    }

    public static Reads count(ClassNode node, Decryptor decryptor) {
        int constant = 0;
        int all = 0;

        for (MethodNode method : node.methods) {
            for (AbstractInsnNode instruction : method.instructions) {
                if (isRead(instruction, decryptor)) {
                    all++;
                    if (constantIndex(instruction, decryptor) != null) {
                        constant++;
                    }
                }
            }
        }
        return new Reads(constant, all);
    }

    /** `getstatic` of the decryptor's field, matched with its owner. */
    private static boolean isRead(AbstractInsnNode instruction, Decryptor decryptor) {
        return instruction.getOpcode() == Opcodes.GETSTATIC
            && instruction instanceof FieldInsnNode get
            && get.owner.equals(decryptor.owner())
            && get.name.equals(decryptor.field())
            && get.desc.equals(STRING_ARRAY);
    }

    // ------------------------------------------------------------ bytecode helpers

    /**
     * Reads `bipush 16; newarray byte; (dup; <index>; <value>; bastore) x16`, the
     * way the key is written in bytecode, in any index order. Null for any other shape.
     */
    private static byte[] byteArrayLiteral(AbstractInsnNode newArray) {
        AbstractInsnNode size = previousReal(newArray);
        if (size == null || !Integer.valueOf(16).equals(intValue(size))) {
            return null;
        }

        byte[] key = new byte[16];
        boolean[] set = new boolean[16];
        AbstractInsnNode cursor = newArray;

        for (int element = 0; element < 16; element++) {
            AbstractInsnNode dup = nextReal(cursor);
            AbstractInsnNode index = dup == null ? null : nextReal(dup);
            AbstractInsnNode value = index == null ? null : nextReal(index);
            AbstractInsnNode store = value == null ? null : nextReal(value);
            if (dup == null || dup.getOpcode() != Opcodes.DUP || store == null || store.getOpcode() != Opcodes.BASTORE) {
                return null;
            }

            Integer at = intValue(index);
            Integer data = intValue(value);
            if (at == null || data == null || at < 0 || at >= 16 || set[at]) {
                return null;
            }
            key[at] = (byte) (int) data;
            set[at] = true;
            cursor = store;
        }

        return key;
    }

    private static boolean contains(byte[] data, byte[] mark) {
        outer:
        for (int start = 0; start + mark.length <= data.length; start++) {
            for (int offset = 0; offset < mark.length; offset++) {
                if (data[start + offset] != mark[offset]) {
                    continue outer;
                }
            }
            return true;
        }
        return false;
    }

    /** The next instruction, skipping labels, frames, line numbers and `nop`s. */
    public static AbstractInsnNode nextReal(AbstractInsnNode instruction) {
        AbstractInsnNode next = instruction.getNext();
        while (next != null && (next.getOpcode() == -1 || next.getOpcode() == Opcodes.NOP)) {
            next = next.getNext();
        }
        return next;
    }

    private static AbstractInsnNode previousReal(AbstractInsnNode instruction) {
        AbstractInsnNode previous = instruction.getPrevious();
        while (previous != null && (previous.getOpcode() == -1 || previous.getOpcode() == Opcodes.NOP)) {
            previous = previous.getPrevious();
        }
        return previous;
    }

    /** The int an instruction pushes, or null when it pushes no constant int. */
    public static Integer intValue(AbstractInsnNode instruction) {
        int opcode = instruction.getOpcode();

        if (opcode >= Opcodes.ICONST_M1 && opcode <= Opcodes.ICONST_5) {
            return opcode - Opcodes.ICONST_0;
        }
        if (opcode == Opcodes.BIPUSH || opcode == Opcodes.SIPUSH) {
            return ((IntInsnNode) instruction).operand;
        }
        if (opcode == Opcodes.LDC && instruction instanceof LdcInsnNode ldc && ldc.cst instanceof Integer value) {
            return value;
        }
        return null;
    }
}
