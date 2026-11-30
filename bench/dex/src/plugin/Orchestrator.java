package plugin;

// A signing-plugin orchestrator of the kind F10 targets: the logic that decides which commands
// reach the native dispatcher lives here in dex bytecode, not in the .so. The interpreter runs
// this method; `doCommand` is a native bound in the library and called through the JNI layer.
public class Orchestrator {
    public static native int doCommand(int cmd, int arg);

    // A config constant set in <clinit> (non-final, so reads are real sget, not inlined) and a
    // counter mutated at run time: exercises class initialization, sget and sput.
    static int base = 1000;
    static int calls;

    public static int withBase(int n) {
        calls = calls + 1;
        return base + doCommand(n, 0) + calls;
    }

    // Pure bytecode: a loop, arithmetic and native calls whose results are combined.
    public static int sign(int seed) {
        int acc = 0;
        for (int i = 0; i < 4; i++) {
            int r = doCommand(i + 1, seed + i);
            acc = acc * 31 + r;
        }
        return acc;
    }

    public static int add(int a, int b) {
        return a + b;
    }

    // A dex-defined helper object the plugin instantiates and mutates: exercises new-instance, an
    // invoke-direct to a dex <init>, invoke-virtual to dex instance methods, and iget/iput fields.
    static final class Accumulator {
        int sum;

        void add(int x) {
            sum += x;
        }

        int get() {
            return sum;
        }
    }

    // Builds a String token from a native result: exercises invoke-virtual to the VM's built-in
    // StringBuilder/String models (javac/d8 desugar `+` to StringBuilder at this min-api).
    public static String label(int n) {
        return "cmd-" + doCommand(n, 0);
    }

    // A String in, a String out: the plugin reads the argument through String model methods
    // (length, charAt) and builds the result with StringBuilder, all driven from bytecode.
    public static String reverse(String s) {
        StringBuilder sb = new StringBuilder();
        for (int i = s.length() - 1; i >= 0; i--) {
            sb.append(s.charAt(i));
        }
        return sb.toString();
    }

    // A guarded native call: the orchestrator rejects bad input by throwing and catches it, the
    // way a plugin shields its caller from a failure. Exercises new-instance/throw of an exception
    // model, move-exception and the try/catch handler table.
    public static int guarded(int n) {
        try {
            if (n < 0) {
                throw new IllegalStateException("negative");
            }
            return doCommand(n, 0);
        } catch (IllegalStateException e) {
            return -1;
        }
    }

    public static int collect(byte[] data) {
        Accumulator acc = new Accumulator();
        for (int i = 0; i < data.length; i++) {
            acc.add(doCommand(data[i] & 0xff, i));
        }
        return acc.get();
    }

    // A 64-bit rolling hash over the native results: exercises long registers, long arithmetic,
    // int-to-long widening of the native's int result, and a wide return.
    public static long digest(byte[] data) {
        long h = 1125899906842597L;
        for (int i = 0; i < data.length; i++) {
            h = h * 31 + doCommand(data[i] & 0xff, i);
        }
        return h;
    }

    // A realistic plugin shape: takes a byte[] and returns a byte[], each byte passed through the
    // native dispatcher. Exercises object registers, array ops and object return/arguments.
    public static byte[] transform(byte[] data) {
        byte[] out = new byte[data.length];
        for (int i = 0; i < data.length; i++) {
            out[i] = (byte) doCommand(data[i] & 0xff, i);
        }
        return out;
    }

    // int[] out (not byte[]): exercises new-array [I, aget on the byte[] in and aput-int on the
    // int[] out, with the full 32-bit native result kept (no &0xff truncation).
    public static int[] widen(byte[] data) {
        int[] out = new int[data.length];
        for (int i = 0; i < data.length; i++) {
            out[i] = doCommand(data[i] & 0xff, i);
        }
        return out;
    }

    // An array of references: exercises new-array of an object type and aput-object/aget-object.
    public static String[] names(int n) {
        String[] out = new String[n];
        for (int i = 0; i < n; i++) {
            out[i] = "cmd-" + doCommand(i, 0);
        }
        return out;
    }

    // A dex object with a wide field and a reference field: exercises iget/iput-wide and
    // iget/iput-object (the tag is read back through String.length).
    static final class Box {
        long total;
        String tag;

        void addWide(long x) {
            total += x;
        }

        void setTag(String t) {
            tag = t;
        }
    }

    public static long boxed(byte[] data, String tag) {
        Box b = new Box();
        b.setTag(tag);
        for (int i = 0; i < data.length; i++) {
            b.addWide(doCommand(data[i] & 0xff, i));
        }
        return b.total + b.tag.length();
    }

    // Float arithmetic: int-to-float on the native results, add-float, div-float, float-to-int.
    public static int favg(byte[] data) {
        float sum = 0f;
        for (int i = 0; i < data.length; i++) {
            sum += doCommand(data[i] & 0xff, i);
        }
        return (int) (sum / data.length);
    }

    // Double arithmetic: int-to-double, mul-double, add-double, double-to-int.
    public static int dscale(int n) {
        double v = doCommand(n, 0);
        v = v * 2.5 + 0.5;
        return (int) v;
    }

    // A command dispatcher. A dense, contiguous switch compiles to packed-switch — the control flow
    // a real orchestrator uses to route a command code to its handler.
    public static int dispatch(int cmd) {
        switch (cmd) {
            case 0:
                return doCommand(10, 0);
            case 1:
                return doCommand(20, 1);
            case 2:
                return doCommand(30, 2);
            case 3:
                return doCommand(40, 3);
            default:
                return -1;
        }
    }

    // A six-argument call: more than the five a 35c invoke can encode, so d8 emits the /range form
    // (invoke-static/range over six consecutive registers).
    static int plus6(int a, int b, int c, int d, int e, int f) {
        return a + b + c + d + e + f;
    }

    public static int wide6(int n) {
        return plus6(n, n + 1, n + 2, n + 3, n + 4, n + 5);
    }

    // A null array dereference: the interpreter must raise a NullPointerException the dex catches,
    // not a hard failure.
    public static int catchNpe(int[] a) {
        try {
            return a.length;
        } catch (NullPointerException e) {
            return 42;
        }
    }

    // An out-of-range array read: a catchable ArrayIndexOutOfBoundsException.
    public static int catchAioobe(byte[] data) {
        try {
            return data[100];
        } catch (ArrayIndexOutOfBoundsException e) {
            return 7;
        }
    }

    // Sparse, non-contiguous keys compile to sparse-switch.
    public static int classify(int n) {
        switch (n) {
            case 1:
                return 100;
            case 100:
                return 200;
            case 1000:
                return 300;
            default:
                return 0;
        }
    }
}
