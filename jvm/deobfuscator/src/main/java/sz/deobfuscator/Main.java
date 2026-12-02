package sz.deobfuscator;

import java.nio.file.Path;

/**
 * `sz-deobfuscator <command> ...`: the Java tool of step 2, run by `sz deobfuscate`.
 *
 * <pre>
 * fix &lt;in.jar&gt; &lt;out.jar&gt;   castore/sastore by array type, nop padding removed
 * </pre>
 *
 * Each command prints one line of JSON with its result and exits with 1 on a
 * failure it reports, 2 on wrong arguments.
 */
public final class Main {
    private Main() {
    }

    public static void main(String[] args) throws Exception {
        if (args.length == 3 && args[0].equals("fix")) {
            System.exit(Fix.run(Path.of(args[1]), Path.of(args[2])));
        }

        System.err.println("usage: sz-deobfuscator fix <in.jar> <out.jar>");
        System.exit(2);
    }
}
