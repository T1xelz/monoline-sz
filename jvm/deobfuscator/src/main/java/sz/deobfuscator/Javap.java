package sz.deobfuscator;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.io.Writer;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.spi.ToolProvider;

/**
 * `javap -c -p` on many classes inside this JVM: one more reader that must
 * accept every class.
 *
 * Classes go through javap in batches on parallel threads; a failing batch is
 * run again class by class to name the culprit. javap reports a class it cannot
 * read as an `Error:` line in its normal output and still exits with 0, so the
 * output is scanned for such lines.
 */
final class Javap {
    private static final int BATCH = 300;

    private Javap() {
    }

    /** Class name → error, for the classes javap fails on. */
    static Map<String, String> failures(Path jar, List<String> names) {
        List<List<String>> batches = new ArrayList<>();
        for (int start = 0; start < names.size(); start += BATCH) {
            batches.add(names.subList(start, Math.min(names.size(), start + BATCH)));
        }

        Map<String, String> failures = new ConcurrentHashMap<>();
        batches.parallelStream().forEach(batch -> {
            if (run(jar, batch, false) == null) {
                return;
            }
            for (String name : batch) {
                String error = run(jar, List.of(name), true);
                if (error != null) {
                    failures.put(name, error);
                }
            }
        });

        return failures;
    }

    /** null when javap reads every class, otherwise the error text. */
    private static String run(Path jar, List<String> names, boolean keepErrorLines) {
        ToolProvider javap = ToolProvider.findFirst("javap").orElseThrow();
        ErrorScan output = new ErrorScan(keepErrorLines);
        StringWriter errors = new StringWriter();

        List<String> arguments = new ArrayList<>(List.of("-c", "-p", "-cp", jar.toString()));
        arguments.addAll(names);
        int status = javap.run(new PrintWriter(output), new PrintWriter(errors), arguments.toArray(String[]::new));

        String text = errors.toString();
        if (status == 0 && !text.contains("Error:") && !output.found) {
            return null;
        }

        if (keepErrorLines && output.found) {
            text = output.errorLines() + " " + text;
        }
        if (text.isBlank()) {
            text = "javap exit " + status;
        }
        return text.strip().replaceAll("\\s+", " ");
    }

    /** Throws the listing away but notices `Error:` at a line start, and keeps those lines when asked. */
    private static final class ErrorScan extends Writer {
        private static final String MARK = "Error:";

        private final boolean keepLines;
        private final StringBuilder line = new StringBuilder();
        private final StringBuilder errorLines = new StringBuilder();

        /** Characters of MARK matched at the start of the line; -1 when the line does not start with it. */
        private int matched;
        boolean found;

        ErrorScan(boolean keepLines) {
            this.keepLines = keepLines;
        }

        @Override
        public void write(char[] buffer, int offset, int length) {
            for (int index = offset; index < offset + length; index++) {
                char character = buffer[index];

                // Only javap's own messages start a line with it; "glGetError:" in a listing does not count.
                if (character == '\n' || character == '\r') {
                    if (keepLines && line.indexOf(MARK) == 0) {
                        errorLines.append(line.toString().strip()).append(' ');
                    }
                    line.setLength(0);
                    matched = 0;
                    continue;
                }

                if (matched >= 0 && matched < MARK.length()) {
                    matched = character == MARK.charAt(matched) ? matched + 1 : -1;
                    if (matched == MARK.length()) {
                        found = true;
                    }
                }
                if (keepLines) {
                    line.append(character);
                }
            }
        }

        String errorLines() {
            if (line.indexOf(MARK) == 0) {
                errorLines.append(line.toString().strip());
            }
            return errorLines.toString().strip();
        }

        @Override
        public void flush() {
        }

        @Override
        public void close() {
        }
    }
}
