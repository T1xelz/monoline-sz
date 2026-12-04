package sun.hotspot;

import java.lang.reflect.Executable;

public class WhiteBox {
    private static final WhiteBox INSTANCE;

    static {
        registerNatives();
        INSTANCE = new WhiteBox();
    }

    private WhiteBox() {
    }

    public static WhiteBox instance() {
        return INSTANCE;
    }

    private static native void registerNatives();

    public native void deoptimizeAll();

    public native int deoptimizeMethod0(Executable method, boolean osr);

    public native boolean isMethodCompiled0(Executable method, boolean osr);

    public native void clearMethodState0(Executable method);

    public native void lockCompilation();

    public native void unlockCompilation();
}
