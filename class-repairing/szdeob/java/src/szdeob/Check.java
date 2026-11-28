package szdeob;

import java.io.BufferedWriter;
import java.io.OutputStreamWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.Enumeration;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.analysis.Analyzer;
import org.objectweb.asm.tree.analysis.AnalyzerException;
import org.objectweb.asm.tree.analysis.BasicValue;
import org.objectweb.asm.tree.analysis.BasicVerifier;
import software.coley.cafedude.io.ClassFileReader;

/**
 * Structural check of every class in a jar.
 *
 * <pre>java szdeob.Check in.jar [--analyze] [--getstatic name:descriptor]</pre>
 *
 * One line per class: {@code name<TAB>ok} or {@code name<TAB>stage<TAB>detail}, where
 * stage is {@code asm} (ASM cannot read it), {@code cafedude} (CAFED00D cannot read it)
 * or {@code analyze} (ASM BasicVerifier finds an inconsistent stack or local type).
 * With {@code --getstatic}, classes reading a matching static field also get a line
 * {@code name<TAB>getstatic<TAB>constant-index reads<TAB>all reads}.
 */
public final class Check {
  public static void main(String[] args) throws Exception {
    boolean analyze = false;
    String field = null;
    for (int i = 1; i < args.length; i++) {
      if (args[i].equals("--analyze")) analyze = true;
      else if (args[i].equals("--getstatic")) field = args[++i];
      else throw new IllegalArgumentException("unknown argument " + args[i]);
    }
    BufferedWriter out = new BufferedWriter(new OutputStreamWriter(System.out, StandardCharsets.UTF_8));
    try (ZipFile jar = new ZipFile(Path.of(args[0]).toFile())) {
      Enumeration<? extends ZipEntry> entries = jar.entries();
      while (entries.hasMoreElements()) {
        ZipEntry entry = entries.nextElement();
        if (!entry.getName().endsWith(".class")) continue;
        byte[] data = jar.getInputStream(entry).readAllBytes();
        // Empty package-info.class records of the archive are resources, not classes.
        if (data.length < 4 || (data[0] & 0xff) != 0xca || (data[1] & 0xff) != 0xfe
            || (data[2] & 0xff) != 0xba || (data[3] & 0xff) != 0xbe) continue;
        String name = entry.getName().substring(0, entry.getName().length() - 6);
        out.write(name + "\t" + check(data, analyze));
        out.newLine();
        if (field != null) {
          int[] count = countGetstatic(data, field);
          if (count[1] > 0) {
            out.write(name + "\tgetstatic\t" + count[0] + "\t" + count[1]);
            out.newLine();
          }
        }
      }
    }
    out.flush();
  }

  /** Matching GETSTATICs as {constant-index reads (getstatic; int constant; aaload), all reads}. */
  private static int[] countGetstatic(byte[] data, String field) {
    int constant = 0;
    int all = 0;
    try {
      ClassNode node = new ClassNode();
      new ClassReader(data).accept(node, ClassReader.SKIP_FRAMES);
      for (MethodNode method : node.methods) {
        for (org.objectweb.asm.tree.AbstractInsnNode insn : method.instructions) {
          if (insn.getOpcode() != org.objectweb.asm.Opcodes.GETSTATIC) continue;
          org.objectweb.asm.tree.FieldInsnNode get = (org.objectweb.asm.tree.FieldInsnNode) insn;
          if (!field.equals(get.name + ":" + get.desc)) continue;
          all++;
          org.objectweb.asm.tree.AbstractInsnNode push = next(insn);
          org.objectweb.asm.tree.AbstractInsnNode load = push == null ? null : next(push);
          if (push != null && load != null && load.getOpcode() == org.objectweb.asm.Opcodes.AALOAD
              && isIntConstant(push)) {
            constant++;
          }
        }
      }
    } catch (Throwable error) {
      return new int[] {0, 0};
    }
    return new int[] {constant, all};
  }

  private static org.objectweb.asm.tree.AbstractInsnNode next(org.objectweb.asm.tree.AbstractInsnNode insn) {
    org.objectweb.asm.tree.AbstractInsnNode n = insn.getNext();
    while (n != null && (n.getOpcode() == -1 || n.getOpcode() == org.objectweb.asm.Opcodes.NOP)) n = n.getNext();
    return n;
  }

  private static boolean isIntConstant(org.objectweb.asm.tree.AbstractInsnNode insn) {
    int op = insn.getOpcode();
    return (op >= org.objectweb.asm.Opcodes.ICONST_M1 && op <= org.objectweb.asm.Opcodes.ICONST_5)
        || op == org.objectweb.asm.Opcodes.BIPUSH || op == org.objectweb.asm.Opcodes.SIPUSH
        || (insn instanceof org.objectweb.asm.tree.LdcInsnNode ldc && ldc.cst instanceof Integer);
  }

  private static String clean(Throwable error) {
    String text = error.getClass().getSimpleName() + ": " + error.getMessage();
    return text.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
  }

  private static String check(byte[] data, boolean analyze) {
    ClassNode node = new ClassNode();
    try {
      new ClassReader(data).accept(node, 0);
    } catch (Throwable error) {
      return "asm\t" + clean(error);
    }
    try {
      new ClassFileReader().read(data);
    } catch (Throwable error) {
      return "cafedude\t" + clean(error);
    }
    if (analyze) {
      for (MethodNode method : node.methods) {
        if (method.instructions.size() == 0) continue;
        try {
          new Analyzer<BasicValue>(new BasicVerifier()).analyze(node.name, method);
        } catch (AnalyzerException error) {
          int opcode = error.node == null ? -1 : error.node.getOpcode();
          String op = opcode >= 0 ? org.objectweb.asm.util.Printer.OPCODES[opcode] : "?";
          return "analyze\t" + method.name + method.desc + " [" + op + "] " + clean(error);
        } catch (Throwable error) {
          return "analyze\t" + method.name + method.desc + " " + clean(error);
        }
      }
    }
    return "ok";
  }
}
