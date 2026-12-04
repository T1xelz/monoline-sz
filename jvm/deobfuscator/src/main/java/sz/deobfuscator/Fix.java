package sz.deobfuscator;

import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.stream.IntStream;

/**
 * `fix <in.jar> <out.jar>`: the fixes every decoded class needs before anything
 * else reads it.
 *
 * Per class, in parallel: `castore`/`sastore` by array type ({@link ArrayStores}),
 * then the `nop` padding removed ({@link Nops}). Resources are copied as they are.
 * Prints one line of JSON with the counts; a class that cannot be fixed fails
 * the command with its name.
 */
final class Fix {
    private Fix() {
    }

    private record Outcome(byte[] data, int stores, int nops, String error) {
    }

    static int run(Path input, Path output) throws Exception {
        Jar jar = Jar.read(input);
        List<Jar.Entry> entries = jar.entries();

        Outcome[] outcomes = new Outcome[entries.size()];
        IntStream.range(0, entries.size()).parallel().forEach(index -> outcomes[index] = fix(entries.get(index)));

        int classes = 0;
        int changed = 0;
        int stores = 0;
        int nops = 0;
        List<String> failures = new ArrayList<>();
        List<byte[]> data = new ArrayList<>(entries.size());

        for (int index = 0; index < entries.size(); index++) {
            Outcome outcome = outcomes[index];
            data.add(outcome.data());

            if (outcome.error() != null) {
                failures.add(Json.object("entry", Json.string(entries.get(index).name()), "error", Json.string(outcome.error())));
                continue;
            }
            if (entries.get(index).isClass()) {
                classes++;
            }
            if (outcome.stores() > 0 || outcome.nops() > 0) {
                changed++;
            }
            stores += outcome.stores();
            nops += outcome.nops();
        }

        if (failures.isEmpty()) {
            jar.withData(data).write(output);
        }

        System.out.println(Json.object(
            "classes", Integer.toString(classes),
            "changed", Integer.toString(changed),
            "stores", Integer.toString(stores),
            "nops", Integer.toString(nops),
            "failures", Json.array(failures)));

        return failures.isEmpty() ? 0 : 1;
    }

    private static Outcome fix(Jar.Entry entry) {
        if (!entry.isClass()) {
            return new Outcome(entry.data(), 0, 0, null);
        }

        // ArrayStores patches a copy in place; Nops writes the class again only when it removed something.
        byte[] data = entry.data().clone();
        try {
            int stores = ArrayStores.fix(data);
            Nops.Result stripped = Nops.strip(data);
            return new Outcome(stripped.data(), stores, stripped.removed(), null);
        } catch (RuntimeException e) {
            return new Outcome(entry.data(), 0, 0, e.toString());
        }
    }
}
