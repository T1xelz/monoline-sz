package sz.probe;

// Number constants as the game reads them from an E629 record. The static
// initializer compares raw bits with the values javac wrote; on a mismatch
// Class.forName in the probe step "protected" fails with
// ExceptionInInitializerError naming the constant.
public final class E629Numbers {
    static {
        check("float 7/3", Float.floatToRawIntBits(7.0F / 3.0F), 0x40155555);
        check("float -0", Float.floatToRawIntBits(-0.0F), 0x80000000);
        check("float +inf", Float.floatToRawIntBits(Float.POSITIVE_INFINITY), 0x7f800000);
        check("float 1e-40", Float.floatToRawIntBits(1e-40F), 0x000116c2);
        check("long", 0x123456789abcdef0L, join(0x12345678, 0x9abcdef0));
        check("double 1/3", Double.doubleToRawLongBits(1.0 / 3.0), join(0x3fd55555, 0x55555555));
        check("double -0", Double.doubleToRawLongBits(-0.0), join(0x80000000, 0));
    }

    // Expected wide values from two ints: a long constant compared with
    // itself would read the same wrong bits twice.
    private static long join(int high, int low) {
        return ((long) high << 32) | (low & 0xffffffffL);
    }

    private static void check(String what, int bits, int expected) {
        if (bits != expected) {
            throw new IllegalStateException(what + ": 0x" + Integer.toHexString(bits));
        }
    }

    private static void check(String what, long bits, long expected) {
        if (bits != expected) {
            throw new IllegalStateException(what + ": 0x" + Long.toHexString(bits));
        }
    }
}
