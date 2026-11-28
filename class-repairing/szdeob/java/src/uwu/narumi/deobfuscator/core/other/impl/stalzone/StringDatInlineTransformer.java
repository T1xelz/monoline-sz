package uwu.narumi.deobfuscator.core.other.impl.stalzone;

import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;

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

import uwu.narumi.deobfuscator.api.asm.ClassWrapper;
import uwu.narumi.deobfuscator.api.transformer.Transformer;

/**
 * Inline the obfuscated string table back into the bytecode.
 *
 * One class of the game (the "decryptor") reads {@code /strings.dat}, decrypts it
 * with AES/ECB/PKCS5Padding using a 16-byte key built in its own bytecode, and
 * stores the strings in one of its static {@code String[]} fields. Every use is
 * {@code getstatic <decryptor>.<field>; <push index>; aaload}; this transformer
 * rewrites every such triple to {@code ldc "<the real string>"}.
 *
 * Nothing is hard-coded: the decryptor, its key and its field are found in the
 * input or library classes (they differ between game builds and realms, e.g.
 * 1713808187.byte in the global client and 390573341.finally in the RU one).
 * {@code strings.dat} is read from the jar's own resources, falling back to the
 * path in the {@code stalzone.stringsDat} system property.
 */
public class StringDatInlineTransformer extends Transformer {

  private static final byte[] RESOURCE_MARK = "strings.dat".getBytes(StandardCharsets.UTF_8);
  private static final String CIPHER = "AES/ECB/PKCS5Padding";
  private static final String STRING_ARRAY = "[Ljava/lang/String;";

  /** The decryptor class, its key and the static field holding the strings. */
  record Decryptor(String owner, String field, byte[] key) {}

  @Override
  protected void transform() throws Exception {
    Decryptor decryptor = findDecryptor();
    if (decryptor == null) {
      LOGGER.warn("no class reads strings.dat with {} and a 16-byte key; skipping", CIPHER);
      return;
    }
    String[] strings = loadStrings(decryptor.key());
    if (strings == null) {
      LOGGER.warn("strings.dat not found (resource 'strings.dat' or -Dstalzone.stringsDat); skipping");
      return;
    }
    LOGGER.info("string table: {}.{} ({} strings)", decryptor.owner(), decryptor.field(), strings.length);
    scopedClasses().parallelStream().forEach(cw -> inlineClass(cw, decryptor, strings));
  }

  /** Searches the input classes, then the libraries (variant runs keep the decryptor there). */
  private Decryptor findDecryptor() {
    List<Decryptor> found = new ArrayList<>();
    for (ClassWrapper cw : context().classes()) {
      Decryptor d = inspect(cw.classNode());
      if (d != null) found.add(d);
    }
    if (found.isEmpty()) {
      for (Map.Entry<String, byte[]> entry : context().getLibraries().compiledClasses().entrySet()) {
        if (!contains(entry.getValue(), RESOURCE_MARK)) continue;
        ClassNode node = new ClassNode();
        new ClassReader(entry.getValue()).accept(node, ClassReader.SKIP_FRAMES);
        Decryptor d = inspect(node);
        if (d != null) found.add(d);
      }
    }
    if (found.size() > 1) {
      throw new IllegalStateException("several string table decryptors: " + found);
    }
    return found.isEmpty() ? null : found.get(0);
  }

  /** The decryptor if this class loads strings.dat with AES, builds a 16-byte key and fills a String[]. */
  private static Decryptor inspect(ClassNode node) {
    boolean resource = false;
    boolean cipher = false;
    byte[] key = null;
    String field = null;
    for (MethodNode mn : node.methods) {
      if (mn.instructions == null) continue;
      for (AbstractInsnNode insn : mn.instructions) {
        if (insn instanceof LdcInsnNode ldc && ldc.cst instanceof String s) {
          if (s.endsWith("strings.dat")) resource = true;
          if (s.equals(CIPHER)) cipher = true;
        } else if (insn.getOpcode() == Opcodes.NEWARRAY && ((IntInsnNode) insn).operand == Opcodes.T_BYTE) {
          byte[] candidate = byteArrayLiteral(insn);
          if (candidate != null) {
            if (key != null && !java.util.Arrays.equals(key, candidate)) return null;  // ambiguous
            key = candidate;
          }
        } else if (insn.getOpcode() == Opcodes.PUTSTATIC) {
          FieldInsnNode put = (FieldInsnNode) insn;
          if (put.owner.equals(node.name) && put.desc.equals(STRING_ARRAY)) field = put.name;
        }
      }
    }
    if (resource && cipher && key != null && field != null) return new Decryptor(node.name, field, key);
    return null;
  }

  /**
   * Reads {@code <16>; newarray byte; (dup; <index>; <value>; bastore) x16}, the way
   * the key is written in bytecode. Returns null for any other shape.
   */
  private static byte[] byteArrayLiteral(AbstractInsnNode newarray) {
    AbstractInsnNode size = previousReal(newarray);
    if (size == null || !Integer.valueOf(16).equals(intValue(size))) return null;
    byte[] key = new byte[16];
    boolean[] set = new boolean[16];
    AbstractInsnNode cursor = newarray;
    for (int i = 0; i < 16; i++) {
      AbstractInsnNode dup = nextReal(cursor);
      AbstractInsnNode index = dup == null ? null : nextReal(dup);
      AbstractInsnNode value = index == null ? null : nextReal(index);
      AbstractInsnNode store = value == null ? null : nextReal(value);
      if (dup == null || dup.getOpcode() != Opcodes.DUP || store == null || store.getOpcode() != Opcodes.BASTORE) {
        return null;
      }
      Integer at = intValue(index);
      Integer b = intValue(value);
      if (at == null || b == null || at < 0 || at >= 16 || set[at]) return null;
      key[at] = (byte) (int) b;
      set[at] = true;
      cursor = store;
    }
    return key;
  }

  private String[] loadStrings(byte[] key) throws Exception {
    byte[] enc = context().getFile("strings.dat");
    if (enc == null) enc = context().getFile("/strings.dat");
    if (enc == null) {
      String p = System.getProperty("stalzone.stringsDat");
      if (p != null) enc = Files.readAllBytes(Path.of(p));
    }
    if (enc == null) return null;

    Cipher cipher = Cipher.getInstance(CIPHER);
    cipher.init(Cipher.DECRYPT_MODE, new SecretKeySpec(key, "AES"));
    byte[] data = cipher.doFinal(enc);

    DataInputStream in = new DataInputStream(new ByteArrayInputStream(data));
    int count = in.readInt();
    String[] out = new String[count];
    for (int i = 0; i < count; i++) {
      out[i] = in.readUTF();  // Java modified-UTF8, exactly how the game reads it
    }
    if (in.available() != 0) throw new IllegalStateException("strings.dat has trailing bytes; wrong key?");
    return out;
  }

  private void inlineClass(ClassWrapper cw, Decryptor decryptor, String[] strings) {
    for (MethodNode mn : cw.classNode().methods) {
      if (mn.instructions == null || mn.instructions.size() == 0) continue;
      for (AbstractInsnNode insn : mn.instructions.toArray()) {
        if (insn.getOpcode() != Opcodes.GETSTATIC) continue;
        FieldInsnNode gs = (FieldInsnNode) insn;
        if (!gs.owner.equals(decryptor.owner()) || !gs.name.equals(decryptor.field())
            || !gs.desc.equals(STRING_ARRAY)) continue;

        AbstractInsnNode push = nextReal(gs);
        if (push == null) continue;
        Integer idx = intValue(push);
        if (idx == null) continue;
        AbstractInsnNode load = nextReal(push);
        if (load == null || load.getOpcode() != Opcodes.AALOAD) continue;
        if (idx < 0 || idx >= strings.length) continue;

        // getstatic; push; aaload  ->  ldc "<string>"
        mn.instructions.insertBefore(gs, new LdcInsnNode(strings[idx]));
        mn.instructions.remove(push);
        mn.instructions.remove(load);
        mn.instructions.remove(gs);
        markChange();
      }
    }
  }

  private static boolean contains(byte[] data, byte[] mark) {
    outer:
    for (int i = 0; i + mark.length <= data.length; i++) {
      for (int j = 0; j < mark.length; j++) {
        if (data[i + j] != mark[j]) continue outer;
      }
      return true;
    }
    return false;
  }

  private static AbstractInsnNode nextReal(AbstractInsnNode in) {
    AbstractInsnNode n = in.getNext();
    // skip labels/frames/lines (-1) and the NOP padding the archive decoder emits
    while (n != null && (n.getOpcode() == -1 || n.getOpcode() == Opcodes.NOP)) n = n.getNext();
    return n;
  }

  private static AbstractInsnNode previousReal(AbstractInsnNode in) {
    AbstractInsnNode n = in.getPrevious();
    while (n != null && (n.getOpcode() == -1 || n.getOpcode() == Opcodes.NOP)) n = n.getPrevious();
    return n;
  }

  /** Constant int value pushed by this instruction, or null. */
  private static Integer intValue(AbstractInsnNode in) {
    int op = in.getOpcode();
    if (op >= Opcodes.ICONST_M1 && op <= Opcodes.ICONST_5) return op - Opcodes.ICONST_0;
    if (op == Opcodes.BIPUSH || op == Opcodes.SIPUSH) return ((IntInsnNode) in).operand;
    if (op == Opcodes.LDC && in instanceof LdcInsnNode l && l.cst instanceof Integer i) return i;
    return null;
  }
}
