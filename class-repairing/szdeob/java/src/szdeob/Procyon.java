package szdeob;

import java.io.StringWriter;
import java.lang.reflect.Method;
import java.util.jar.JarFile;

/**
 * Decompiles classes with Procyon to check that it does not crash.
 *
 * <pre>java -cp classes;procyon.jar szdeob.Procyon in.jar name...</pre>
 *
 * Procyon is loaded reflectively (Recaf bundles it), so this compiles without it.
 * Prints {@code name<TAB>ok<TAB>characters} or {@code name<TAB>fail<TAB>error}.
 */
public final class Procyon {
  public static void main(String[] args) throws Exception {
    Class<?> settingsType = Class.forName("com.strobel.decompiler.DecompilerSettings");
    Class<?> loaderType = Class.forName("com.strobel.assembler.metadata.ITypeLoader");
    Class<?> outputType = Class.forName("com.strobel.decompiler.ITextOutput");
    Object settings = settingsType.getMethod("javaDefaults").invoke(null);
    Object loader = Class.forName("com.strobel.assembler.metadata.JarTypeLoader")
        .getConstructor(JarFile.class).newInstance(new JarFile(args[0]));
    settingsType.getMethod("setTypeLoader", loaderType).invoke(settings, loader);
    Method decompile = Class.forName("com.strobel.decompiler.Decompiler")
        .getMethod("decompile", String.class, outputType, settingsType);
    for (int i = 1; i < args.length; i++) {
      StringWriter text = new StringWriter();
      Object output = Class.forName("com.strobel.decompiler.PlainTextOutput")
          .getConstructor(java.io.Writer.class).newInstance(text);
      try {
        decompile.invoke(null, args[i], output, settings);
        System.out.println(args[i] + "\tok\t" + text.getBuffer().length());
      } catch (java.lang.reflect.InvocationTargetException error) {
        Throwable cause = error.getCause();
        System.out.println(args[i] + "\tfail\t" + cause.getClass().getName() + ": "
            + String.valueOf(cause.getMessage()).replace('\n', ' '));
      }
    }
  }
}
