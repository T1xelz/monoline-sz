import java.nio.file.Files;
import java.nio.file.Paths;

public class HotSwapControl {
    private static native void replace(byte[] bytes);

    public static int value() {
        return 10;
    }

    public static int caller() {
        return value() + 1;
    }

    private static void check(int expected) {
        if (value() != expected || caller() != expected + 1) {
            throw new AssertionError("direct or inlined caller still uses the old body");
        }
        long total = 0;
        for (int index = 0; index < 200_000; index++) {
            total += caller();
        }
        if (total != 200_000L * (expected + 1)) {
            throw new AssertionError("warmed caller returned an inconsistent value: " + total);
        }
        System.out.println("CONTROL value=" + expected + " caller=" + (expected + 1));
    }

    public static void main(String[] args) throws Exception {
        System.load(Paths.get(args[0]).toAbsolutePath().toString());
        byte[] original = Files.readAllBytes(Paths.get(args[1]));
        byte[] replacement = Files.readAllBytes(Paths.get(args[2]));
        check(10);
        try {
            replace(new byte[] {0, 1, 2});
            throw new AssertionError("invalid class was accepted");
        } catch (IllegalStateException expected) {
            System.out.println("CONTROL invalid-class=rejected");
        }
        check(10);
        replace(replacement);
        check(20);
        replace(original);
        check(10);
        System.out.println("CONTROL redefine-and-restore=passed");
    }
}
