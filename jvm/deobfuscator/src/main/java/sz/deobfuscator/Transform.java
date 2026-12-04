package sz.deobfuscator;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.function.Supplier;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.tree.ClassNode;

import sz.deobfuscator.StringTable.Decryptor;
import sz.deobfuscator.StringTable.Reads;
import sz.deobfuscator.narumi.EmptyTryCatchTransformer;
import sz.deobfuscator.narumi.StringDatInlineTransformer;
import uwu.narumi.deobfuscator.Deobfuscator;
import uwu.narumi.deobfuscator.api.context.DeobfuscatorOptions;
import uwu.narumi.deobfuscator.api.transformer.Transformer;
import uwu.narumi.deobfuscator.core.other.impl.clean.peephole.NopCleanTransformer;
import uwu.narumi.deobfuscator.core.other.impl.universal.UniversalFlowTransformer;

/**
 * `transform <in.jar> <out.jar> [--lib <jar>]...`: narumi with our transformers.
 *
 * In order: `strings.dat` back into the bytecode ({@link StringDatInlineTransformer}),
 * narumi's flow cleanup ({@link UniversalFlowTransformer}: jumps, switches,
 * constants, useless pops, dead code), `nop`s left by the cleanup, and empty
 * try-catch ranges the cleanup leaves ({@link EmptyTryCatchTransformer}).
 * Libraries give the class hierarchy for frame computation. Every class is
 * written again with frames computed.
 *
 * Any error narumi logs fails the command ({@link ErrorLog}), and so does a
 * change in the set of classes. Prints one line of JSON: classes, the string
 * table and its reads before and after, errors.
 */
final class Transform {
    private Transform() {
    }

    @SuppressWarnings("unchecked")
    static int run(Path input, Path output, List<Path> libraries) throws Exception {
        ErrorLog log = ErrorLog.install();

        Supplier<Transformer>[] transformers = new Supplier[] {
            StringDatInlineTransformer::new,
            UniversalFlowTransformer::new,
            NopCleanTransformer::new,
            EmptyTryCatchTransformer::new,
        };

        // continueOnError keeps narumi going; its errors are collected and fail the run below.
        DeobfuscatorOptions.Builder options = DeobfuscatorOptions.builder()
            .inputJar(input)
            .outputJar(output)
            .transformers(transformers)
            .continueOnError()
            .classWriterFlags(ClassWriter.COMPUTE_FRAMES);
        if (!libraries.isEmpty()) {
            options.libraries(libraries.toArray(Path[]::new));
        }

        Files.deleteIfExists(output);
        Deobfuscator.from(options.build()).start();

        Map<String, ClassNode> before = classes(input);
        Map<String, ClassNode> after = classes(output);

        List<String> errors = new ArrayList<>(log.errors());
        if (!before.keySet().equals(after.keySet())) {
            TreeSet<String> changed = new TreeSet<>(before.keySet());
            changed.removeAll(after.keySet());
            errors.add("classes lost or added by narumi, e.g. " + changed.stream().limit(5).toList());
        }

        // Libraries are read only when the decryptor is not among the input classes (a variant jar).
        boolean inInput = before.values().stream().anyMatch(node -> StringTable.inspect(node) != null);
        Decryptor decryptor = null;
        try {
            List<byte[]> libraryClasses = inInput ? List.of() : libraryClasses(libraries);
            decryptor = StringTable.find(new ArrayList<>(before.values()), libraryClasses);
        } catch (IllegalStateException e) {
            errors.add("cannot count string table reads: " + e.getMessage());
        }

        Reads readsBefore = decryptor == null ? new Reads(0, 0) : total(before, decryptor);
        Reads readsAfter = decryptor == null ? new Reads(0, 0) : total(after, decryptor);

        List<String> remaining = new ArrayList<>();
        for (Map.Entry<String, ClassNode> entry : after.entrySet()) {
            Reads reads = decryptor == null ? new Reads(0, 0) : StringTable.count(entry.getValue(), decryptor);
            if (reads.all() > 0) {
                remaining.add(Json.object(
                    "class", Json.string(entry.getKey()),
                    "constant", Integer.toString(reads.constant()),
                    "all", Integer.toString(reads.all())));
            }
        }

        if (!errors.isEmpty()) {
            Files.deleteIfExists(output);
        }

        System.out.println(Json.object(
            "classes", Integer.toString(after.size()),
            "string_table", Json.string(decryptor == null ? "" : decryptor.toString()),
            "reads_before", reads(readsBefore),
            "reads_after", reads(readsAfter),
            "remaining_reads", Json.array(remaining),
            "errors", Json.array(errors.stream().map(Json::string).toList())));

        return errors.isEmpty() ? 0 : 1;
    }

    /** Entry name without `.class` → class, for every class file of a jar. */
    private static Map<String, ClassNode> classes(Path path) throws Exception {
        Map<String, ClassNode> classes = new TreeMap<>();

        for (Jar.Entry entry : Jar.read(path).entries()) {
            if (entry.isClass()) {
                ClassNode node = new ClassNode();
                new ClassReader(entry.data()).accept(node, ClassReader.SKIP_FRAMES);
                classes.put(entry.name().substring(0, entry.name().length() - 6), node);
            }
        }
        return classes;
    }

    private static List<byte[]> libraryClasses(List<Path> libraries) throws Exception {
        List<byte[]> classes = new ArrayList<>();
        for (Path library : libraries) {
            for (Jar.Entry entry : Jar.read(library).entries()) {
                if (entry.isClass()) {
                    classes.add(entry.data());
                }
            }
        }
        return classes;
    }

    private static Reads total(Map<String, ClassNode> classes, Decryptor decryptor) {
        int constant = 0;
        int all = 0;
        for (ClassNode node : classes.values()) {
            Reads reads = StringTable.count(node, decryptor);
            constant += reads.constant();
            all += reads.all();
        }
        return new Reads(constant, all);
    }

    private static String reads(Reads reads) {
        return Json.object("constant", Integer.toString(reads.constant()), "all", Integer.toString(reads.all()));
    }
}
