package n4.air;

import android.view.Surface;

/** Bridge to the Rust core (libn4air.so). */
public final class N4Air {
    static { System.loadLibrary("n4air"); }

    /** Start AirPlay advertising + serving; no-op after the first call. */
    static native void start(String dir, String name);

    /** Hand the video surface to the mirroring decoder (null = detach). */
    static native void setSurface(Surface s);

    /** Update HLS / URL playback state reported to Apple clients via /playback-info. */
    static native void setPlaybackInfo(double duration, double position, float rate, boolean ready, boolean playing);

    static void onMirror(int state) {
        AirService s = AirService.instance;
        if (s != null) s.onMirror(state);
    }

    static void onVideoSize(int w, int h) {
        AirService s = AirService.instance;
        if (s != null) s.onVideoSize(w, h);
    }

    static void onSession(int active, String label) {
        AirService s = AirService.instance;
        if (s != null) s.onSession(active, label);
    }

    static void onVideoPlay(String url, float startPos) {
        AirService s = AirService.instance;
        if (s != null) s.onVideoPlay(url, startPos);
    }

    static void onVideoScrub(float pos) {
        AirService s = AirService.instance;
        if (s != null) s.onVideoScrub(pos);
    }

    static void onVideoRate(float rate) {
        AirService s = AirService.instance;
        if (s != null) s.onVideoRate(rate);
    }

    static void onVideoStop() {
        AirService s = AirService.instance;
        if (s != null) s.onVideoStop();
    }

    static void onVolume(float gain) {
        AirService s = AirService.instance;
        if (s != null) s.onVolume(gain);
    }

    private N4Air() {}
}
