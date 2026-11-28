import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;

public final class NativePoolCheck extends ClassLoader {
    public static void main(String[] arguments) throws Exception {
        NativePoolCheck loader = new NativePoolCheck();
        for (String argument : arguments) {
            Path path = Paths.get(argument);
            byte[] data = Files.readAllBytes(path);
            Class<?> defined = loader.defineClass(null, data, 0, data.length);
            loader.resolveClass(defined);
            System.out.println(defined.getName() + ": OK");
        }
    }
}
