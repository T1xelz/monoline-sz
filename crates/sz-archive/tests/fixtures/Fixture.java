// Test input of tests/encode_class.rs: one class with the parts a record holds.
// Build: javac --release 8 -g Fixture.java Lambda.java
public class Fixture implements Runnable {
    public static final int INT = 123456;
    public static final long LONG = 1234567890123L;
    public static final float FLOAT = 1.5f;
    public static final double DOUBLE = 2.5;
    public static final String TEXT = "text";

    private int count;

    @Deprecated
    public int choose(int value) {
        switch (value) {
            case 1:
                return 10;
            case 2:
                return 20;
            case 3:
                return 30;
            default:
                break;
        }
        switch (value) {
            case 100:
                return 1;
            case 5000:
                return 2;
            default:
                return value > 7 ? 3 : 4;
        }
    }

    public Object constants() {
        Object[] values = {123456, 1.5f, 1234567890123L, 2.5, "text", Fixture.class};
        return values;
    }

    public int divide(int left, int right) {
        try {
            return left / right;
        } catch (ArithmeticException error) {
            return -1;
        }
    }

    @Override
    public void run() {
        for (int index = 0; index < 3; index++) {
            count += index;
        }
    }
}
