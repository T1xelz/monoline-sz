package szdeob;

import java.io.PrintWriter;
import java.io.StringWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.spi.ToolProvider;

/**
 * Runs {@code javap -c -p} on many classes inside one JVM.
 *
 * <pre>java szdeob.Javap in.jar names.txt</pre>
 *
 * names.txt holds one class name per line. Classes go through javap in batches on
 * parallel threads (one JVM start instead of one per batch); a failing batch is
 * retried class by class. Prints {@code name<TAB>error} for every class javap fails
 * on (non-zero exit or an "Error:" line); nothing for the rest.
 */
public final class Javap {
  private static final int BATCH = 300;

  public static void main(String[] args) throws Exception {
    String jar = args[0];
    List<String> names = new ArrayList<>();
    for (String line : Files.readAllLines(Path.of(args[1]), StandardCharsets.UTF_8)) {
      if (!line.isBlank()) names.add(line.strip());
    }
    List<List<String>> batches = new ArrayList<>();
    for (int i = 0; i < names.size(); i += BATCH) {
      batches.add(names.subList(i, Math.min(names.size(), i + BATCH)));
    }
    Map<String, String> failures = new ConcurrentHashMap<>();
    batches.parallelStream().forEach(batch -> {
      if (run(jar, batch, false) == null) return;
      for (String name : batch) {
        String error = run(jar, List.of(name), true);
        if (error != null) failures.put(name, error);
      }
    });
    for (Map.Entry<String, String> failure : new TreeMap<>(failures).entrySet()) {
      System.out.println(failure.getKey() + "\t" + failure.getValue());
    }
  }

  /** Discards javap's listing but notices "Error:" in it; keeps "Error:" lines when asked. */
  private static final class ErrorScan extends Writer {
    private static final String MARK = "Error:";
    private final boolean keepLines;
    private final StringBuilder line = new StringBuilder();
    private final StringBuilder errorLines = new StringBuilder();
    private int column;  // chars of MARK matched at the start of the line, -1 if not
    boolean found;

    ErrorScan(boolean keepLines) {
      this.keepLines = keepLines;
    }

    @Override
    public void write(char[] buffer, int offset, int length) {
      for (int i = offset; i < offset + length; i++) {
        char c = buffer[i];
        // javap's own messages start a line; "Error:" inside a listing (glGetError:) does not count.
        if (c == '\n' || c == '\r') {
          if (keepLines && column >= 0 && line.length() > 0 && line.indexOf(MARK) == 0) {
            errorLines.append(line.toString().strip()).append(' ');
          }
          line.setLength(0);
          column = 0;
          continue;
        }
        if (column >= 0 && column < MARK.length()) {
          column = c == MARK.charAt(column) ? column + 1 : -1;
          if (column == MARK.length()) found = true;
        }
        if (keepLines) line.append(c);
      }
    }

    String errorLines() {
      if (line.indexOf(MARK) == 0) errorLines.append(line.toString().strip());
      return errorLines.toString().strip();
    }

    @Override
    public void flush() {}

    @Override
    public void close() {}
  }

  /** Returns null when javap succeeds on every class, else the error text. */
  private static String run(String jar, List<String> names, boolean keepOutput) {
    ToolProvider javap = ToolProvider.findFirst("javap").orElseThrow();
    // javap reports unreadable classes as "Error:" lines on its normal output, with exit 0.
    ErrorScan output = new ErrorScan(keepOutput);
    StringWriter errors = new StringWriter();
    List<String> args = new ArrayList<>(List.of("-c", "-p", "-cp", jar));
    args.addAll(names);
    int status = javap.run(new PrintWriter(output), new PrintWriter(errors), args.toArray(new String[0]));
    String text = errors.toString();
    if (status == 0 && !text.contains("Error:") && !output.found) return null;
    if (keepOutput && output.found) text = output.errorLines() + " " + text;
    if (text.isBlank()) text = "javap exit " + status;
    return text.strip().replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
  }
}
