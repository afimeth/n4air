package n4.air;

import android.view.Surface;

/** Bridge to the Rust core (libn4air.so). */
public final class N4Air {
    static { System.loadLibrary("n4air"); }

    /** Start AirPlay advertising + serving; no-op after the first call. */
    static native void start(String dir, String name);

    /** Hand the video surface to the decoder (null = decode off-screen). */
    static native void setSurface(Surface s);

    /** Called from Rust: 1 = mirroring video started, 0 = session ended. */
    static void onMirror(int state) {
        AirService s = AirService.instance;
        if (s != null) s.onMirror(state);
    }

    private N4Air() {}
}
