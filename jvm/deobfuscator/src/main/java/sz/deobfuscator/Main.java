package sz.deobfuscator;

import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;

/**
 * `sz-deobfuscator <command> ...`: the Java tool of step 2, run by `sz deobfuscate`.
 *
 * <pre>
 * fix &lt;in.jar&gt; &lt;out.jar&gt;                       castore/sastore by array type, nop padding removed
 * check &lt;classes.jar&gt; [--variant &lt;n.jar&gt;]...   structure checks
 * transform &lt;in.jar&gt; &lt;out.jar&gt; [--lib &lt;jar&gt;]... strings.dat inlined, flow cleaned (narumi)
 * verify &lt;jar&gt; [--classpath &lt;jar&gt;]... [--decompile &lt;n&gt;]   HotSpot link of every class, Vineflower sample
 * show &lt;class&gt; &lt;out&gt; [--lib &lt;jar&gt;]...                javap listing and Vineflower source of one class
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

        if (args.length >= 2 && args.length % 2 == 0 && args[0].equals("check")) {
            List<Path> variants = new ArrayList<>();
            for (int index = 2; index < args.length; index += 2) {
                if (!args[index].equals("--variant")) {
                    usage();
                }
                variants.add(Path.of(args[index + 1]));
            }
            System.exit(Check.run(Path.of(args[1]), variants));
        }

        if (args.length >= 3 && args.length % 2 == 1 && args[0].equals("transform")) {
            List<Path> libraries = new ArrayList<>();
            for (int index = 3; index < args.length; index += 2) {
                if (!args[index].equals("--lib")) {
                    usage();
                }
                libraries.add(Path.of(args[index + 1]));
            }
            System.exit(Transform.run(Path.of(args[1]), Path.of(args[2]), libraries));
        }

        if (args.length >= 2 && args.length % 2 == 0 && args[0].equals("verify")) {
            List<Path> classpath = new ArrayList<>();
            int decompile = 0;
            for (int index = 2; index < args.length; index += 2) {
                switch (args[index]) {
                    case "--classpath" -> classpath.add(Path.of(args[index + 1]));
                    case "--decompile" -> decompile = Integer.parseInt(args[index + 1]);
                    default -> usage();
                }
            }
            System.exit(Verify.run(Path.of(args[1]), classpath, decompile));
        }

        if (args.length >= 3 && args.length % 2 == 1 && args[0].equals("show")) {
            List<Path> libraries = new ArrayList<>();
            for (int index = 3; index < args.length; index += 2) {
                if (!args[index].equals("--lib")) {
                    usage();
                }
                libraries.add(Path.of(args[index + 1]));
            }
            System.exit(Show.run(Path.of(args[1]), Path.of(args[2]), libraries));
        }

        usage();
    }

    private static void usage() {
        System.err.println("usage: sz-deobfuscator fix <in.jar> <out.jar>");
        System.err.println("       sz-deobfuscator check <classes.jar> [--variant <n.jar>]...");
        System.err.println("       sz-deobfuscator transform <in.jar> <out.jar> [--lib <jar>]...");
        System.err.println("       sz-deobfuscator verify <jar> [--classpath <jar>]... [--decompile <n>]");
        System.err.println("       sz-deobfuscator show <class> <out> [--lib <jar>]...");
        System.exit(2);
    }
}
