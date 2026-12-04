package sz.probe;

// The class the probe step "protected" loads from its E629 record (made by
// `sz encode`). Each member gives the step something to check: the
// constructor ran, a loop, a switch, a caught exception and a static field
// all work after the record is decoded by the game.
public final class E629Probe {
    public static int calls;

    public int x;

    public E629Probe() {
        x = 7;
    }

    // 1 + 2 + 3 + 4 through a loop and a switch; the parse fails on purpose.
    public static int v() {
        int total = 0;
        for (int step = 1; step <= 4; step++) {
            switch (step) {
                case 1:
                    total += 1;
                    break;
                case 2:
                    total += 2;
                    break;
                default:
                    total += step;
                    break;
            }
        }
        try {
            total += Integer.parseInt("not a number");
        } catch (NumberFormatException expected) {
            return total;
        }
        return -1;
    }

    public static void w() {
        calls++;
    }
}
