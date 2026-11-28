package szdeob.fixtures;

import java.util.ArrayList;
import java.util.Iterator;
import java.util.List;
import java.util.function.IntUnaryOperator;

public final class RuntimeFeatures extends ArrayList<Integer> implements IntUnaryOperator {
    private static final long serialVersionUID = 1L;
    private static int initializationTrace;
    private static final int BASE = initialize();
    private static int sideEffects;
    private static volatile long sharedValue;

    private final int bias;
    private volatile int lastInput;

    public RuntimeFeatures() {
        this(7);
    }

    public RuntimeFeatures(int bias) {
        super(4);
        this.bias = bias;
        this.lastInput = -1;
        super.add(Integer.valueOf(bias));
    }

    private static int initialize() {
        initializationTrace++;
        return 35;
    }

    @Override
    public synchronized int applyAsInt(int input) {
        require(Thread.holdsLock(this));
        lastInput = input;
        return input + bias;
    }

    private static void require(boolean condition) {
        if (!condition) {
            throw new AssertionError("runtime fixture failed");
        }
    }

    private static int finish(boolean fail) {
        try {
            if (fail) {
                throw new IllegalArgumentException("expected failure");
            }
            return 5;
        } finally {
            sideEffects++;
        }
    }

    private static void checkFinallyAndMonitors() {
        sideEffects = 0;
        require(finish(false) == 5);
        require(sideEffects == 1);
        try {
            finish(true);
            throw new AssertionError("missing finally exception");
        } catch (IllegalArgumentException expected) {
            require(sideEffects == 2);
        }

        Object lock = new Object();
        require(!Thread.holdsLock(lock));
        synchronized (lock) {
            require(Thread.holdsLock(lock));
            synchronized (lock) {
                require(Thread.holdsLock(lock));
                sideEffects++;
            }
            require(Thread.holdsLock(lock));
        }
        require(!Thread.holdsLock(lock));
        try {
            synchronized (lock) {
                require(Thread.holdsLock(lock));
                throw new IllegalStateException("expected locked failure");
            }
        } catch (IllegalStateException expected) {
            require(!Thread.holdsLock(lock));
            sideEffects++;
        }
        require(sideEffects == 4);
    }

    private static void checkArrays() {
        boolean[] booleans = new boolean[2];
        byte[] bytes = new byte[2];
        char[] chars = new char[2];
        short[] shorts = new short[2];
        int[][] ints = new int[2][3];
        long[] longs = new long[2];
        float[] floats = new float[2];
        double[] doubles = new double[2];
        booleans[1] = true;
        bytes[1] = -128;
        chars[1] = '\uffff';
        shorts[1] = -32768;
        ints[1][2] = 42;
        longs[1] = Long.MIN_VALUE;
        floats[1] = Float.NaN;
        doubles[1] = -0.0;
        require(!booleans[0] && booleans[1]);
        require(bytes[0] == 0 && bytes[1] == -128);
        require(chars[0] == 0 && chars[1] == 65535);
        require(shorts[0] == 0 && shorts[1] == -32768);
        require(ints.length == 2 && ints[0].length == 3 && ints[1][2] == 42);
        require(longs[0] == 0L && longs[1] == Long.MIN_VALUE);
        require(floats[0] == 0.0f && Float.isNaN(floats[1]));
        require(doubles[0] == 0.0 && Double.doubleToRawLongBits(doubles[1]) == Long.MIN_VALUE);

        int caught = 0;
        try {
            ints[2][0] = 1;
        } catch (ArrayIndexOutOfBoundsException expected) {
            caught++;
        }
        try {
            int[] invalid = new int[-1];
            require(invalid.length == 0);
        } catch (NegativeArraySizeException expected) {
            caught++;
        }
        try {
            Object[] strings = new String[1];
            strings[0] = Integer.valueOf(1);
        } catch (ArrayStoreException expected) {
            caught++;
        }
        require(caught == 3);
    }

    private static void checkReferences() {
        Object number = Integer.valueOf(3);
        require(number instanceof Integer);
        require(!(number instanceof String));
        require(((Integer) number).intValue() == 3);
        Object missing = null;
        require(!(missing instanceof Object));
        require((String) missing == null);

        int caught = 0;
        try {
            String invalid = (String) number;
            require(invalid.length() == 0);
        } catch (ClassCastException expected) {
            caught++;
        }
        try {
            ((String) missing).length();
        } catch (NullPointerException expected) {
            caught++;
        }
        require(caught == 2);
    }

    public static int value() {
        require(initializationTrace == 1 && BASE == 35);
        RuntimeFeatures instance = new RuntimeFeatures();
        IntUnaryOperator operation = instance;
        require(operation.applyAsInt(BASE) == 42);
        require(instance.lastInput == BASE);
        require(!Thread.holdsLock(instance));
        require(new RuntimeFeatures(2).applyAsInt(40) == 42);

        List<Integer> values = instance;
        require(values.size() == 1 && values.get(0).intValue() == 7);
        values.add(Integer.valueOf(35));
        int sum = 0;
        Iterator<Integer> iterator = values.iterator();
        while (iterator.hasNext()) {
            sum += iterator.next().intValue();
        }
        require(sum == 42);
        require(values.remove(0).intValue() == 7);
        require(values.size() == 1);
        sharedValue = 0x123456789abcdef0L;
        require(sharedValue == 0x123456789abcdef0L);

        checkFinallyAndMonitors();
        checkArrays();
        checkReferences();
        return 42;
    }

    public static void main(String[] args) {
        System.out.println(value());
    }
}
