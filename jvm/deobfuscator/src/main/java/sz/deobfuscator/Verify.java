package sz.deobfuscator;

import java.net.URL;
import java.net.URLClassLoader;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.jar.Manifest;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

import org.jetbrains.java.decompiler.main.decompiler.BaseDecompiler;
import org.jetbrains.java.decompiler.main.extern.IFernflowerLogger;
import org.jetbrains.java.decompiler.main.extern.IResultSaver;

/**
 * `verify <jar> [--classpath <jar>]... [--decompile <n>]`: the final checks
 * that need a JVM.
 *
 * Every class of the jar is loaded without initialisation and its members are
 * listed, which makes HotSpot link and verify it. The jar comes first on the
 * class path, then the other jars; the JDK classes come from this JVM.
 * `NoClassDefFoundError` for a class that no given jar holds is not an error:
 * the client refers to server classes it does not ship. Then the `n` largest
 * classes are decompiled with Vineflower.
 *
 * Prints one line of JSON: classes, linked, the absent classes and how many
 * classes need each, the decompiled sample, and problems.
 */
final class Verify {
    private static final int SAMPLE_ABSENT = 20;
    private static final String NOT_DECOMPILED = "Couldn't be decompiled";

    private Verify() {
    }

    record Result(int classes, int linked, Map<String, Integer> absent, Map<String, Integer> decompiled, List<String> problems) {
    }

    static int run(Path jar, List<Path> classpath, int decompile) throws Exception {
        Result result = verify(jar, classpath, decompile);

        List<String> absent = result.absent().entrySet().stream()
            .sorted(Map.Entry.<String, Integer>comparingByValue().reversed().thenComparing(Map.Entry.comparingByKey()))
            .limit(SAMPLE_ABSENT)
            .map(entry -> Json.object("class", Json.string(entry.getKey()), "needed_by", Integer.toString(entry.getValue())))
            .toList();
        List<String> decompiled = result.decompiled().entrySet().stream()
            .map(entry -> Json.object("class", Json.string(entry.getKey()), "characters", Integer.toString(entry.getValue())))
            .toList();

        System.out.println(Json.object(
            "classes", Integer.toString(result.classes()),
            "linked", Integer.toString(result.linked()),
            "absent_classes", Integer.toString(result.absent().size()),
            "needing_absent", Integer.toString(result.absent().values().stream().mapToInt(Integer::intValue).sum()),
            "absent_sample", Json.array(absent),
            "decompiled", Json.array(decompiled),
            "problems", Json.array(result.problems().stream().map(Json::string).toList())));

        return result.problems().isEmpty() ? 0 : 1;
    }

    static Result verify(Path jar, List<Path> classpath, int decompile) throws Exception {
        Map<String, byte[]> classes = new TreeMap<>();
        for (Jar.Entry entry : Jar.read(jar).entries()) {
            if (entry.isClass() && !entry.name().endsWith("module-info.class")) {
                classes.put(entry.name().substring(0, entry.name().length() - 6), entry.data());
            }
        }

        Set<String> known = new HashSet<>(classes.keySet());
        for (Path path : classpath) {
            for (Jar.Entry entry : Jar.read(path).entries()) {
                if (entry.name().endsWith(".class")) {
                    known.add(entry.name().substring(0, entry.name().length() - 6));
                }
            }
        }

        List<String> problems = new ArrayList<>();
        Map<String, Integer> absent = new TreeMap<>();
        int linked = link(jar, classpath, classes.keySet(), known, absent, problems);

        Map<String, Integer> decompiled = decompile(classes, decompile, problems);
        return new Result(classes.size(), linked, absent, decompiled, problems);
    }

    // ------------------------------------------------------------ HotSpot

    private static int link(
        Path jar,
        List<Path> classpath,
        Set<String> names,
        Set<String> known,
        Map<String, Integer> absent,
        List<String> problems) throws Exception {

        List<URL> urls = new ArrayList<>();
        urls.add(jar.toUri().toURL());
        for (Path path : classpath) {
            urls.add(path.toUri().toURL());
        }

        int linked = 0;
        try (URLClassLoader loader = new URLClassLoader(urls.toArray(URL[]::new), ClassLoader.getPlatformClassLoader())) {
            for (String name : names) {
                try {
                    Class<?> type = Class.forName(name.replace('/', '.'), false, loader);
                    if (type.getClassLoader() != loader) {
                        throw new LinkageError("resolved outside the checked jars");
                    }

                    // Listing the members links the class, and linking verifies it.
                    type.getDeclaredMethods();
                    type.getDeclaredConstructors();
                    type.getDeclaredFields();
                    linked++;
                } catch (LinkageError | ClassNotFoundException | SecurityException e) {
                    String message = String.valueOf(e.getMessage()).lines().findFirst().orElse("");

                    if (e instanceof NoClassDefFoundError && !known.contains(message)) {
                        absent.merge(message, 1, Integer::sum);
                    } else {
                        problems.add("hotspot: " + name + ": " + e.getClass().getSimpleName() + ": " + shorten(message));
                    }
                }
            }
        }

        return linked;
    }

    // ------------------------------------------------------------ Vineflower

    /** Decompile the `count` largest classes; returns class → length of the source. */
    private static Map<String, Integer> decompile(Map<String, byte[]> classes, int count, List<String> problems) throws Exception {
        List<String> sample = classes.entrySet().stream()
            .sorted(Comparator.comparingInt((Map.Entry<String, byte[]> entry) -> -entry.getValue().length)
                .thenComparing(Map.Entry::getKey))
            .limit(count)
            .map(Map.Entry::getKey)
            .toList();
        if (sample.isEmpty()) {
            return Map.of();
        }

        // Vineflower reads archives: the sample goes into a jar of its own.
        Path folder = Files.createTempDirectory("sz-verify");
        Path input = folder.resolve("sample.jar");
        try (ZipOutputStream zip = new ZipOutputStream(Files.newOutputStream(input))) {
            for (String name : sample) {
                zip.putNextEntry(new ZipEntry(name + ".class"));
                zip.write(classes.get(name));
                zip.closeEntry();
            }
        }

        Map<String, String> sources = new HashMap<>();
        List<String> errors = new ArrayList<>();
        BaseDecompiler decompiler = new BaseDecompiler(new Collector(sources), Map.of(), new Logger(errors));
        decompiler.addSource(input.toFile());
        decompiler.decompileContext();

        Files.deleteIfExists(input);
        Files.deleteIfExists(folder);

        for (String error : errors) {
            problems.add("vineflower: " + shorten(error));
        }

        Map<String, Integer> decompiled = new TreeMap<>();
        for (String name : sample) {
            String source = sources.get(name);
            if (source == null || source.isBlank()) {
                problems.add("vineflower: " + name + ": no source");
            } else if (source.contains(NOT_DECOMPILED)) {
                problems.add("vineflower: " + name + ": a method could not be decompiled");
            } else {
                decompiled.put(name, source.length());
            }
        }
        return decompiled;
    }

    /** Keeps the source of every class Vineflower writes, by internal name. */
    private record Collector(Map<String, String> sources) implements IResultSaver {
        @Override
        public void saveClassEntry(String path, String archive, String qualifiedName, String entryName, String content) {
            sources.put(qualifiedName, content);
        }

        @Override
        public void saveClassFile(String path, String qualifiedName, String entryName, String content, int[] mapping) {
            sources.put(qualifiedName, content);
        }

        @Override
        public void saveFolder(String path) {
        }

        @Override
        public void copyFile(String source, String path, String entryName) {
        }

        @Override
        public void createArchive(String path, String archiveName, Manifest manifest) {
        }

        @Override
        public void saveDirEntry(String path, String archiveName, String entryName) {
        }

        @Override
        public void copyEntry(String source, String path, String archiveName, String entry) {
        }

        @Override
        public void closeArchive(String path, String archiveName) {
        }
    }

    /** Keeps Vineflower's errors. */
    private static final class Logger extends IFernflowerLogger {
        private final List<String> errors;

        Logger(List<String> errors) {
            this.errors = errors;
        }

        @Override
        public void writeMessage(String message, Severity severity) {
            if (severity == Severity.ERROR) {
                errors.add(message);
            }
        }

        @Override
        public void writeMessage(String message, Severity severity, Throwable error) {
            if (severity == Severity.ERROR) {
                errors.add(message + ": " + error);
            }
        }
    }

    private static String shorten(String text) {
        String single = text.replaceAll("\\s+", " ");
        return single.length() <= 200 ? single : single.substring(0, 200);
    }
}
