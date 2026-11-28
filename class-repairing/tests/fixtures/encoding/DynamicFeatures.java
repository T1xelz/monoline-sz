package szdeob.fixtures;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.ObjectInputStream;
import java.io.ObjectOutputStream;
import java.io.Serializable;
import java.util.function.Function;
import java.util.function.IntUnaryOperator;
import java.util.function.Supplier;

public final class DynamicFeatures {
    private DynamicFeatures() {
    }

    private static void require(boolean condition, String label) {
        if (!condition) {
            throw new AssertionError(label);
        }
    }

    private static IntUnaryOperator captured(int increment) {
        return input -> input + increment;
    }

    private static String concatenate(int number, Object value) {
        return "value=" + number + ";object=" + value;
    }

    private static Object roundTrip(Serializable value) throws IOException, ClassNotFoundException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (ObjectOutputStream output = new ObjectOutputStream(bytes)) {
            output.writeObject(value);
        }
        try (ObjectInputStream input = new ObjectInputStream(new ByteArrayInputStream(bytes.toByteArray()))) {
            return input.readObject();
        }
    }

    public static int value() {
        IntUnaryOperator stateless = input -> input + 2;
        require(stateless.applyAsInt(40) == 42, "stateless lambda");
        IntUnaryOperator withCapture = captured(7);
        require(withCapture.applyAsInt(35) == 42, "captured lambda");

        Function<String, Integer> length = String::length;
        require(length.apply("abcd").intValue() == 4, "unbound method reference");
        String text = "forty-two";
        Supplier<Integer> boundLength = text::length;
        require(boundLength.get().intValue() == 9, "bound method reference");
        Supplier<StringBuilder> constructor = StringBuilder::new;
        require(constructor.get().append(42).toString().equals("42"), "constructor reference");
        require(concatenate(42, "ok").equals("value=42;object=ok"), "dynamic string concat");
        require(concatenate(0, null).equals("value=0;object=null"), "dynamic null concat");

        int capturedValue = 7;
        IntUnaryOperator serializable = (IntUnaryOperator & Serializable) input -> input + capturedValue;
        require(serializable.applyAsInt(35) == 42, "serializable lambda original");
        try {
            Object restored = roundTrip((Serializable) serializable);
            require(restored instanceof IntUnaryOperator, "serializable lambda restored type");
            require(restored instanceof Serializable, "serializable lambda restored marker");
            require(((IntUnaryOperator) restored).applyAsInt(35) == 42, "serializable lambda restored call");
        } catch (IOException | ClassNotFoundException failure) {
            throw new AssertionError("serializable lambda round trip", failure);
        }
        return 42;
    }

    public static void main(String[] args) {
        System.out.println(value());
    }
}
