package sz.deobfuscator;

import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.concurrent.ConcurrentHashMap;

import org.objectweb.asm.ClassReader;
import org.objectweb.asm.tree.ClassNode;
import org.objectweb.asm.tree.MethodNode;
import org.objectweb.asm.tree.analysis.Analyzer;
import org.objectweb.asm.tree.analysis.AnalyzerException;
import org.objectweb.asm.tree.analysis.BasicValue;
import org.objectweb.asm.tree.analysis.BasicVerifier;
import org.objectweb.asm.util.Printer;
import software.coley.cafedude.io.ClassFileReader;

/**
 * `check <classes.jar> [--variant <n.jar>]...`: structure checks. Nothing is
 * repaired; every problem is listed.
 *
 * Per class: the strict {@link ClassFile} walk (with modified UTF-8), the entry
 * name, ASM, CAFED00D, ASM's BasicVerifier on every method, and `javap -c -p`.
 * Over the whole set: no class is its own ancestor or its own outer class. The
 * base jar is checked alone, and the set once more with each variant jar in
 * place of the base copies of its classes.
 *
 * Prints one line of JSON: class counts and problems by `<set>:<kind>`.
 */
final class Check {
    private static final int DETAIL = 200;

    private Check() {
    }

    /** What the checks found: class counts and problems by `<set>:<kind>`. */
    record Result(int classes, int variantClasses, Map<String, List<String>> problems) {
    }

    static int run(Path base, List<Path> variants) throws Exception {
        Result result = check(base, variants);

        List<String> kinds = new ArrayList<>();
        for (Map.Entry<String, List<String>> kind : result.problems().entrySet()) {
            List<String> messages = kind.getValue().stream().map(Json::string).toList();
            kinds.add(Json.string(kind.getKey()) + ": " + Json.array(messages));
        }

        System.out.println(Json.object(
            "classes", Integer.toString(result.classes()),
            "variant_classes", Integer.toString(result.variantClasses()),
            "problems", "{" + String.join(", ", kinds) + "}"));

        return result.problems().isEmpty() ? 0 : 1;
    }

    static Result check(Path base, List<Path> variants) throws Exception {
        Map<String, List<String>> problems = new TreeMap<>();

        Map<String, byte[]> baseClasses = classes(base);
        Map<String, ClassFile> baseFiles = checkClasses(base, baseClasses, "base", problems);
        checkGraphs(baseFiles, "base", problems);

        int variantClasses = 0;
        for (int number = 0; number < variants.size(); number++) {
            String label = "variant" + number;
            Map<String, byte[]> classes = classes(variants.get(number));
            variantClasses += classes.size();

            // The variant's classes replace the base copies of the same names.
            Map<String, ClassFile> files = new TreeMap<>(baseFiles);
            files.putAll(checkClasses(variants.get(number), classes, label, problems));
            checkGraphs(files, label, problems);
        }

        return new Result(baseClasses.size(), variantClasses, problems);
    }

    /** Entry name → bytes of the class files in a jar, sorted by name. */
    private static Map<String, byte[]> classes(Path path) throws Exception {
        Map<String, byte[]> classes = new TreeMap<>();
        for (Jar.Entry entry : Jar.read(path).entries()) {
            if (entry.isClass()) {
                classes.put(entry.name(), entry.data());
            }
        }
        return classes;
    }

    // ------------------------------------------------------------ per class

    /** Checks every class; returns the readable ones by entry name. */
    private static Map<String, ClassFile> checkClasses(
        Path jar,
        Map<String, byte[]> classes,
        String label,
        Map<String, List<String>> problems) {

        Map<String, ClassFile> files = new ConcurrentHashMap<>();
        Map<String, List<String[]>> found = new ConcurrentHashMap<>();

        classes.entrySet().parallelStream().forEach(entry -> {
            List<String[]> classProblems = new ArrayList<>();
            ClassFile file = checkClass(entry.getKey(), entry.getValue(), classProblems);
            if (file != null) {
                files.put(entry.getKey(), file);
            }
            if (!classProblems.isEmpty()) {
                found.put(entry.getKey(), classProblems);
            }
        });

        // Sorted by entry, so the report is the same on every run.
        for (List<String[]> classProblems : new TreeMap<>(found).values()) {
            for (String[] problem : classProblems) {
                add(problems, label + ":" + problem[0], problem[1]);
            }
        }

        List<String> names = classes.keySet().stream().map(entry -> entry.substring(0, entry.length() - 6)).toList();
        new TreeMap<>(Javap.failures(jar, names))
            .forEach((name, error) -> add(problems, label + ":javap", name + ": " + shorten(error)));

        return new TreeMap<>(files);
    }

    /** Adds {kind, message} pairs to `problems`; returns the parsed class, or null when it cannot be read. */
    private static ClassFile checkClass(String entry, byte[] data, List<String[]> problems) {
        ClassFile file;
        try {
            file = ClassFile.parse(data);
        } catch (ClassFile.FormatException e) {
            problems.add(new String[] {"unparseable", entry + ": " + e.getMessage()});
            file = null;
        }

        if (file != null) {
            if (!(file.name() + ".class").equals(entry)) {
                problems.add(new String[] {"entry_name", entry + " declares " + file.name()});
            }
            if (!file.badUtf8().isEmpty()) {
                List<Integer> first = file.badUtf8().subList(0, Math.min(5, file.badUtf8().size()));
                problems.add(new String[] {"modified_utf8", file.name() + ": CP " + first});
            }
        }

        String name = entry.substring(0, entry.length() - 6);
        String java = javaCheck(data);
        if (java != null) {
            int tab = java.indexOf('\t');
            problems.add(new String[] {java.substring(0, tab), name + ": " + shorten(java.substring(tab + 1))});
        }

        return file;
    }

    /** `kind<TAB>detail` for the first reader that rejects the class, or null. */
    private static String javaCheck(byte[] data) {
        ClassNode node = new ClassNode();
        try {
            new ClassReader(data).accept(node, 0);
        } catch (Throwable e) {
            return "asm\t" + describe(e);
        }

        try {
            new ClassFileReader().read(data);
        } catch (Throwable e) {
            return "cafedude\t" + describe(e);
        }

        // BasicVerifier checks stack and local consistency, not assignability: no class hierarchy is needed.
        for (MethodNode method : node.methods) {
            if (method.instructions.size() == 0) {
                continue;
            }
            try {
                new Analyzer<BasicValue>(new BasicVerifier()).analyze(node.name, method);
            } catch (AnalyzerException e) {
                int opcode = e.node == null ? -1 : e.node.getOpcode();
                String instruction = opcode >= 0 ? Printer.OPCODES[opcode] : "?";
                return "analyze\t" + method.name + method.desc + " [" + instruction + "] " + describe(e);
            } catch (Throwable e) {
                return "analyze\t" + method.name + method.desc + " " + describe(e);
            }
        }

        return null;
    }

    // ------------------------------------------------------------ whole set

    private static void checkGraphs(Map<String, ClassFile> files, String label, Map<String, List<String>> problems) {
        Map<String, String> supers = new HashMap<>();
        for (ClassFile file : files.values()) {
            if (file.superName() != null) {
                supers.put(file.name(), file.superName());
            }
        }
        for (String name : new TreeSet<>(cycles(supers))) {
            add(problems, label + ":inheritance_cycle", name + " -> " + supers.get(name));
        }

        Map<String, String> outer = outerRelation(files.values());
        for (String name : new TreeSet<>(cycles(outer))) {
            add(problems, label + ":nesting_cycle", name + " -> " + outer.get(name));
        }
    }

    /**
     * Class → its declared outer class. InnerClasses entries of any class count,
     * the first one wins; a class's own declaration (its own InnerClasses entry or
     * EnclosingMethod) overrides them.
     */
    private static Map<String, String> outerRelation(Collection<ClassFile> files) {
        Map<String, String> relation = new HashMap<>();

        for (ClassFile file : files) {
            new TreeMap<>(file.outerOf()).forEach(relation::putIfAbsent);
        }
        for (ClassFile file : files) {
            String own = file.outerOf().getOrDefault(file.name(), file.enclosing());
            if (own != null) {
                relation.put(file.name(), own);
            }
        }

        return relation;
    }

    /** Nodes that lie on a cycle of a graph where every node has at most one successor. */
    static Set<String> cycles(Map<String, String> next) {
        Set<String> onCycle = new HashSet<>();
        Set<String> done = new HashSet<>();

        for (String start : new TreeSet<>(next.keySet())) {
            List<String> path = new ArrayList<>();
            Map<String, Integer> position = new HashMap<>();

            String current = start;
            while (next.containsKey(current) && !done.contains(current) && !position.containsKey(current)) {
                position.put(current, path.size());
                path.add(current);
                current = next.get(current);
            }

            if (position.containsKey(current)) {
                onCycle.addAll(path.subList(position.get(current), path.size()));
            }
            done.addAll(path);
        }

        return onCycle;
    }

    // ------------------------------------------------------------ helpers

    private static void add(Map<String, List<String>> problems, String kind, String message) {
        problems.computeIfAbsent(kind, key -> new ArrayList<>()).add(message);
    }

    private static String describe(Throwable e) {
        return (e.getClass().getSimpleName() + ": " + e.getMessage()).replaceAll("\\s+", " ");
    }

    private static String shorten(String text) {
        return text.length() <= DETAIL ? text : text.substring(0, DETAIL);
    }
}
