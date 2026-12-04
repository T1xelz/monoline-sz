package cc.monoline.livetest2;

public class Carrier {
    public int read() {
        return ((Target) (Object) this).secret + 100;
    }
}
