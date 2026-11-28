package szdeob;

import java.io.FileOutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Enumeration;
import java.util.List;
import java.util.stream.IntStream;
import java.util.zip.CRC32;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;
import java.util.zip.ZipOutputStream;

/**
 * Post-decode fixes of every class in one pass per jar, classes in parallel.
 *
 * <pre>java szdeob.Fix a.jar [b.jar]...</pre>
 *
 * Per class: castore/sastore by array type ({@link ArrayStores#fix}), then the nop
 * padding removed ({@link Nops#strip}). Each jar is read once and rewritten in
 * place with its entry order and times. Prints {@code jar<TAB>entry<TAB>stores<TAB>nops}
 * for every changed class, and {@code failed<TAB>jar<TAB>entry} for a class the nop
 * pass could not write back (it keeps its bytes).
 */
public final class Fix {
  public static void main(String[] args) throws Exception {
    for (String arg : args) fixJar(Path.of(arg));
  }

  static void fixJar(Path jarPath) throws Exception {
    List<ZipEntry> entries = new ArrayList<>();
    List<byte[]> data = new ArrayList<>();
    try (ZipFile jar = new ZipFile(jarPath.toFile())) {
      Enumeration<? extends ZipEntry> all = jar.entries();
      while (all.hasMoreElements()) {
        ZipEntry entry = all.nextElement();
        entries.add(entry);
        data.add(jar.getInputStream(entry).readAllBytes());
      }
    }
    String[] lines = new String[entries.size()];
    IntStream.range(0, entries.size()).parallel().forEach(i -> {
      String name = entries.get(i).getName();
      byte[] bytes = data.get(i);
      if (!name.endsWith(".class") || bytes.length <= 4 || (bytes[0] & 0xff) != 0xca) return;
      int stores = ArrayStores.fix(bytes);  // patches bytes in place
      int[] removed = {0};
      try {
        byte[] stripped = Nops.strip(bytes, removed);
        if (removed[0] > 0) data.set(i, stripped);
      } catch (RuntimeException e) {
        lines[i] = "failed\t" + jarPath + "\t" + name;
        return;
      }
      if (stores > 0 || removed[0] > 0) lines[i] = jarPath + "\t" + name + "\t" + stores + "\t" + removed[0];
    });
    boolean changed = false;
    for (String line : lines) {
      if (line != null) {
        System.out.println(line);
        changed = true;
      }
    }
    if (!changed) return;
    Path temp = jarPath.resolveSibling(jarPath.getFileName() + ".tmp");
    try (ZipOutputStream out = new ZipOutputStream(new FileOutputStream(temp.toFile()))) {
      for (int i = 0; i < entries.size(); i++) {
        ZipEntry entry = entries.get(i);
        byte[] bytes = data.get(i);
        ZipEntry copy = new ZipEntry(entry.getName());
        copy.setTime(entry.getTime());
        copy.setMethod(entry.getMethod());
        if (entry.getMethod() == ZipEntry.STORED) {
          CRC32 crc = new CRC32();
          crc.update(bytes);
          copy.setSize(bytes.length);
          copy.setCompressedSize(bytes.length);
          copy.setCrc(crc.getValue());
        }
        out.putNextEntry(copy);
        out.write(bytes);
        out.closeEntry();
      }
    }
    Files.move(temp, jarPath, StandardCopyOption.REPLACE_EXISTING);
  }
}
