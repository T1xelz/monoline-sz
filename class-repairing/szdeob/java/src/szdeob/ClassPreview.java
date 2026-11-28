package szdeob;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.io.Writer;
import java.lang.reflect.InvocationTargetException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.jar.JarFile;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassVisitor;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.util.TraceClassVisitor;

/** Prints one restored class as ASM bytecode or Procyon Java source. */
public final class ClassPreview {
  public static void main(String[] args) throws Exception {
    if (args[0].equals("bytecode")) {
      bytecode(args);
    } else if (args[0].equals("decompile")) {
      decompile(args);
    } else {
      throw new IllegalArgumentException("Unknown preview kind: " + args[0]);
    }
  }

  private static void bytecode(String[] args) throws Exception {
    ClassReader reader = new ClassReader(Files.readAllBytes(Path.of(args[1])));
    TraceClassVisitor printer = new TraceClassVisitor(new PrintWriter(System.out));
    if (args.length < 5) {
      reader.accept(printer, 0);
      return;
    }
    boolean[] found = {false};
    reader.accept(new ClassVisitor(Opcodes.ASM9, printer) {
      @Override
      public MethodVisitor visitMethod(int access, String name, String descriptor,
          String signature, String[] exceptions) {
        if (!name.equals(args[3]) || !descriptor.equals(args[4])) {
          return null;
        }
        found[0] = true;
        return super.visitMethod(access, name, descriptor, signature, exceptions);
      }
    }, 0);
    if (!found[0]) {
      throw new IllegalArgumentException("Method not found: " + args[3] + args[4]);
    }
  }

  private static void decompile(String[] args) throws Exception {
    Class<?> settingsType = Class.forName("com.strobel.decompiler.DecompilerSettings");
    Class<?> loaderType = Class.forName("com.strobel.assembler.metadata.ITypeLoader");
    Class<?> outputType = Class.forName("com.strobel.decompiler.ITextOutput");
    Object settings = settingsType.getMethod("javaDefaults").invoke(null);
    try (JarFile jar = new JarFile(args[1])) {
      Object loader = Class.forName("com.strobel.assembler.metadata.JarTypeLoader")
          .getConstructor(JarFile.class).newInstance(jar);
      settingsType.getMethod("setTypeLoader", loaderType).invoke(settings, loader);
      StringWriter text = new StringWriter();
      Object output = Class.forName("com.strobel.decompiler.PlainTextOutput")
          .getConstructor(Writer.class).newInstance(text);
      try {
        Class.forName("com.strobel.decompiler.Decompiler")
            .getMethod("decompile", String.class, outputType, settingsType)
            .invoke(null, args[2], output, settings);
      } catch (InvocationTargetException error) {
        throw new IllegalStateException("Procyon failed", error.getCause());
      }
      System.out.print(text);
    }
  }
}
