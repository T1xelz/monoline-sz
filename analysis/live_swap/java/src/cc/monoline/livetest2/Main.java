package cc.monoline.livetest2;

import java.io.File;
import java.io.FileWriter;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Files;

public class Main {
    private static final String DIR = System.getProperty("java.io.tmpdir") + "/monoline-live-swap/";
    private static final StringBuilder LOG = new StringBuilder();

    private static Object whiteBox;
    private static Method read;
    private static volatile long last;

    public static void run() throws Exception {
        Class.forName("cc.monoline.livetest2.Carrier");
        read = Target.class.getDeclaredMethod("read");
        start(new Runnable() {
            @Override
            public void run() {
                hotLoop();
            }
        }, "monoline-live2-hot");
        start(new Runnable() {
            @Override
            public void run() {
                control();
            }
        }, "monoline-live2-control");
    }

    private static void start(Runnable body, String name) {
        Thread thread = new Thread(body, name);
        thread.setDaemon(true);
        thread.start();
    }

    private static void hotLoop() {
        Target target = new Target();

        while (true) {
            long sum = 0;

            for (int i = 0; i < 1000000; i++) {
                sum += target.read();
            }

            last = sum / 1000000;
        }
    }

    private static void control() {
        while (true) {
            try {
                File command = new File(DIR + "command.txt");

                if (command.exists()) {
                    String text = new String(Files.readAllBytes(command.toPath()), "UTF-8").trim();
                    command.delete();
                    execute(text);
                }

                String compiled = whiteBox == null ? "?" : String.valueOf(call("isMethodCompiled0", read, false));
                FileWriter out = new FileWriter(DIR + "live2.txt");
                out.write(System.currentTimeMillis() + " value=" + last + " compiled=" + compiled + "\n" + LOG);
                out.close();
                Thread.sleep(300);
            } catch (Throwable error) {
                LOG.append("control error ").append(error).append('\n');
            }
        }
    }

    private static void execute(String text) throws Exception {
        LOG.append("command ").append(text).append('\n');

        if (text.equals("whitebox")) {
            byte[] record = Files.readAllBytes(new File(DIR + "wb/sun.hotspot.WhiteBox.e629").toPath());
            Field field = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe");
            field.setAccessible(true);
            Object unsafe = field.get(null);
            Method define = unsafe.getClass().getMethod("defineClass", String.class, byte[].class, int.class, int.class,
                    ClassLoader.class, java.security.ProtectionDomain.class);
            Class<?> type = (Class<?>) define.invoke(unsafe, "sun.hotspot.WhiteBox", record, 0, record.length, null, null);
            LOG.append("defined ").append(type).append(" loader ").append(type.getClassLoader()).append('\n');
            whiteBox = type.getMethod("instance").invoke(null);
            LOG.append("whitebox ready\n");
        } else if (text.equals("lock")) {
            call("lockCompilation");
        } else if (text.equals("deopt")) {
            call("clearMethodState0", read);
            call("deoptimizeAll");
            call("unlockCompilation");
            LOG.append("deoptimized\n");
        }
    }

    private static Object call(String name, Object... arguments) throws Exception {
        for (Method method : whiteBox.getClass().getMethods()) {
            if (method.getName().equals(name)) {
                return method.invoke(whiteBox, arguments);
            }
        }

        throw new NoSuchMethodException(name);
    }
}
