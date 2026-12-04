package sz.deobfuscator;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.spi.ToolProvider;

import org.jetbrains.java.decompiler.main.decompiler.BaseDecompiler;

/**
 * `show <class file> <out folder> [--lib <jar>]...`: one class to read, as
 * `javap -c -p -s -constants` output (`<name>.javap.txt`) and Vineflower's
 * source (`<name>.java`). The jars are libraries for Vineflower: types and
 * members of the classes the class uses.
 *
 * Prints one line of JSON: the two files (null when not written) and problems.
 */
final class Show {
    private Show() {
    }

    static int run(Path classFile, Path out, List<Path> libraries) throws Exception {
        Files.createDirectories(out);
        String name = classFile.getFileName().toString().replaceFirst("\\.class$", "");
        List<String> problems = new ArrayList<>();

        Path javap = out.resolve(name + ".javap.txt");
        String listing = javap(classFile, problems);
        Files.writeString(javap, listing, StandardCharsets.UTF_8);

        Path java = out.resolve(name + ".java");
        String source = decompile(classFile, libraries, problems);
        if (source == null) {
            Files.deleteIfExists(java);
        } else {
            Files.writeString(java, source, StandardCharsets.UTF_8);
        }

        System.out.println(Json.object(
            "javap", Json.string(javap.toString()),
            "java", source == null ? "null" : Json.string(java.toString()),
            "problems", Json.array(problems.stream().map(Json::string).toList())));
        return problems.isEmpty() ? 0 : 1;
    }

    private static String javap(Path classFile, List<String> problems) {
        ToolProvider javap = ToolProvider.findFirst("javap").orElseThrow();
        StringWriter output = new StringWriter();
        StringWriter errors = new StringWriter();
        int status = javap.run(new PrintWriter(output), new PrintWriter(errors),
            "-c", "-p", "-s", "-constants", classFile.toString());
        if (status != 0 || !errors.toString().isBlank()) {
            problems.add("javap: exit " + status + " " + errors.toString().strip());
        }
        return output.toString();
    }

    /** The source, or null when Vineflower gives none. */
    private static String decompile(Path classFile, List<Path> libraries, List<String> problems) {
        Map<String, String> sources = new HashMap<>();
        List<String> errors = new ArrayList<>();
        BaseDecompiler decompiler = new BaseDecompiler(new Verify.Collector(sources), Map.of(), new Verify.Logger(errors));
        decompiler.addSource(classFile.toFile());
        for (Path library : libraries) {
            decompiler.addLibrary(library.toFile());
        }
        decompiler.decompileContext();

        for (String error : errors) {
            problems.add("vineflower: " + error.replaceAll("\\s+", " "));
        }
        if (sources.isEmpty()) {
            problems.add("vineflower: no source (an inner class is decompiled with its outer class)");
            return null;
        }
        return String.join("\n", sources.values());
    }
}
