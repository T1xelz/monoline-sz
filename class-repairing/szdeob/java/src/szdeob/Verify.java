package szdeob;

import java.io.BufferedWriter;
import java.io.OutputStreamWriter;
import java.net.URL;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.Enumeration;
import java.util.zip.ZipEntry;
import java.util.zip.ZipFile;

/**
 * Load, link and verify every class of a jar in this JVM (HotSpot's own verifier).
 *
 * <pre>java szdeob.Verify check.jar [classpath.jar]...</pre>
 *
 * Classes come from check.jar first, then the other jars. Each class is loaded
 * without initialisation; reflecting on its members makes the JVM link, and so
 * verify, it. One line per class: {@code name<TAB>ok} or
 * {@code name<TAB>ErrorClass<TAB>message (first line)}.
 */
public final class Verify {
  public static void main(String[] args) throws Exception {
    URL[] urls = new URL[args.length];
    for (int i = 0; i < args.length; i++) urls[i] = Path.of(args[i]).toUri().toURL();
    BufferedWriter out = new BufferedWriter(new OutputStreamWriter(System.out, StandardCharsets.UTF_8));
    try (ZipFile jar = new ZipFile(Path.of(args[0]).toFile());
         URLClassLoader loader = new URLClassLoader(urls, ClassLoader.getPlatformClassLoader())) {
      Enumeration<? extends ZipEntry> entries = jar.entries();
      while (entries.hasMoreElements()) {
        String entry = entries.nextElement().getName();
        if (!entry.endsWith(".class") || entry.endsWith("module-info.class")) continue;
        String name = entry.substring(0, entry.length() - 6);
        String result;
        try {
          Class<?> type = Class.forName(name.replace('/', '.'), false, loader);
          if (type.getClassLoader() != loader) throw new LinkageError("resolved outside the checked jars");
          type.getDeclaredMethods();
          type.getDeclaredConstructors();
          type.getDeclaredFields();
          result = "ok";
        } catch (LinkageError | ClassNotFoundException | SecurityException failure) {
          String message = String.valueOf(failure.getMessage()).split("\n", 2)[0].replace('\t', ' ');
          result = failure.getClass().getSimpleName() + "\t" + message;
        }
        out.write(name + "\t" + result);
        out.newLine();
      }
    }
    out.flush();
  }
}
