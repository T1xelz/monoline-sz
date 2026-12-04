// Test input of tests/encode_class.rs: a lambda compiles to invokedynamic, which the encoder refuses.
public class Lambda {
    public Runnable task() {
        return () -> { };
    }
}
