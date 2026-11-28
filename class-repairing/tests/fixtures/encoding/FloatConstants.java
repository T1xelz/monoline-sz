package szdeob.fixtures;

public final class FloatConstants {
    private FloatConstants() {
    }

    private static void check(float actual, int expectedBits, String label) {
        if (Float.floatToRawIntBits(actual) != expectedBits) {
            throw new AssertionError(label);
        }
    }

    private static float divide(float dividend, float divisor) {
        return dividend / divisor;
    }

    public static int value() {
        check(7.0f, 0x40e00000, "float ldc 7");
        check(3.0f, 0x40400000, "float ldc 3");
        check(7.0f / 3.0f, 0x40155555, "float ldc folded 7/3");
        check(-0.0f, 0x80000000, "float ldc negative zero");
        check(Float.POSITIVE_INFINITY, 0x7f800000, "float ldc positive infinity");
        check(Float.NEGATIVE_INFINITY, 0xff800000, "float ldc negative infinity");
        check(Float.NaN, 0x7fc00000, "float ldc canonical NaN");
        check(Float.MIN_VALUE, 0x00000001, "float ldc minimum subnormal");
        check(Float.MAX_VALUE, 0x7f7fffff, "float ldc maximum finite");
        check(divide(7.0f, 3.0f), 0x40155555, "float fdiv runtime 7/3");
        return 42;
    }

    public static void main(String[] args) {
        System.out.println(value());
    }
}
