package szdeob;

import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.function.Supplier;
import org.objectweb.asm.ClassWriter;
import uwu.narumi.deobfuscator.Deobfuscator;
import uwu.narumi.deobfuscator.api.context.DeobfuscatorOptions;
import uwu.narumi.deobfuscator.api.transformer.Transformer;
import uwu.narumi.deobfuscator.core.other.composed.general.ComposedGeneralFlowTransformer;
import uwu.narumi.deobfuscator.core.other.composed.general.ComposedPeepholeCleanTransformer;
import uwu.narumi.deobfuscator.core.other.impl.stalzone.DeadStrategyCleanTransformer;
import uwu.narumi.deobfuscator.core.other.impl.stalzone.EmptyTryCatchTransformer;
import uwu.narumi.deobfuscator.core.other.impl.clean.peephole.NopCleanTransformer;
import uwu.narumi.deobfuscator.core.other.impl.stalzone.FieldAccessorInlineTransformer;
import uwu.narumi.deobfuscator.core.other.impl.stalzone.NumberStrategyTransformer;
import uwu.narumi.deobfuscator.core.other.impl.stalzone.StringDatInlineTransformer;
import uwu.narumi.deobfuscator.core.other.impl.universal.UniversalFlowTransformer;
import uwu.narumi.deobfuscator.core.other.impl.universal.UniversalNumberTransformer;

/**
 * Runs narumi transformers chosen by name.
 *
 * <pre>java szdeob.Run --in in.jar --out out.jar [--lib lib.jar]... --transformers strings,flow</pre>
 *
 * Libraries are used only for class hierarchy and frame computation.
 */
public final class Run {
  static final Map<String, Supplier<Transformer>> TRANSFORMERS = new LinkedHashMap<>();

  static {
    TRANSFORMERS.put("strings", StringDatInlineTransformer::new);
    TRANSFORMERS.put("flow", UniversalFlowTransformer::new);
    TRANSFORMERS.put("number-strategy", NumberStrategyTransformer::new);
    TRANSFORMERS.put("field-accessor", FieldAccessorInlineTransformer::new);
    TRANSFORMERS.put("universal-number", UniversalNumberTransformer::new);
    TRANSFORMERS.put("dead-strategy", DeadStrategyCleanTransformer::new);
    TRANSFORMERS.put("peephole", ComposedPeepholeCleanTransformer::new);
    TRANSFORMERS.put("general-flow", ComposedGeneralFlowTransformer::new);
  }

  @SuppressWarnings("unchecked")
  public static void main(String[] args) {
    Path in = null;
    Path out = null;
    List<Path> libraries = new ArrayList<>();
    List<Supplier<Transformer>> chosen = new ArrayList<>();
    for (int i = 0; i < args.length; i++) {
      switch (args[i]) {
        case "--in" -> in = Path.of(args[++i]);
        case "--out" -> out = Path.of(args[++i]);
        case "--lib" -> libraries.add(Path.of(args[++i]));
        case "--transformers" -> {
          for (String name : args[++i].split(",")) {
            Supplier<Transformer> supplier = TRANSFORMERS.get(name.trim());
            if (supplier == null) {
              throw new IllegalArgumentException("unknown transformer " + name + "; known: " + TRANSFORMERS.keySet());
            }
            chosen.add(supplier);
          }
        }
        case "--list" -> {
          System.out.println(String.join("\n", TRANSFORMERS.keySet()));
          return;
        }
        default -> throw new IllegalArgumentException("unknown argument " + args[i]);
      }
    }
    if (in == null || out == null || chosen.isEmpty()) {
      throw new IllegalArgumentException("--in, --out and --transformers are required");
    }
    // Last: transformers leave nops behind, and flow cleanup can leave try-catch blocks
    // with empty ranges, which HotSpot rejects.
    chosen.add(NopCleanTransformer::new);
    chosen.add(EmptyTryCatchTransformer::new);
    DeobfuscatorOptions.Builder options = DeobfuscatorOptions.builder()
        .inputJar(in)
        .outputJar(out)
        .transformers(chosen.toArray(new Supplier[0]))
        .continueOnError()
        .classWriterFlags(ClassWriter.COMPUTE_FRAMES);
    if (!libraries.isEmpty()) options.libraries(libraries.toArray(new Path[0]));
    Deobfuscator.from(options.build()).start();
    System.out.println("RUN DONE -> " + out);
  }
}
