package n4.air;

import android.app.Activity;
import android.graphics.Color;
import android.media.AudioAttributes;
import android.media.MediaPlayer;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Gravity;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.TextView;

/** Full-screen aspect-ratio-preserving surface for both AirPlay Mirroring and HLS/URL video casting. */
public final class VideoActivity extends Activity implements SurfaceHolder.Callback {
    private static final String TAG = "n4air";
    static volatile VideoActivity current;

    private final Handler main = new Handler(Looper.getMainLooper());
    private FrameLayout root;
    private SurfaceView sv;
    private TextView hint;
    private int videoW = 1920;
    private int videoH = 1080;
    private boolean surfaceReady = false;

    private MediaPlayer mp;
    private boolean hlsActive = false;
    private boolean hlsPrepared = false;
    private float hlsPendingStart = 0f;
    private String hlsQueuedUrl = null;

    private final Runnable pollPlayback = new Runnable() {
        @Override public void run() {
            if (!hlsActive || mp == null) return;
            try {
                if (hlsPrepared) {
                    double dur = mp.getDuration() > 0 ? mp.getDuration() / 1000.0 : 0.0;
                    double pos = mp.getCurrentPosition() / 1000.0;
                    float rate = mp.isPlaying() ? 1.0f : 0.0f;
                    N4Air.setPlaybackInfo(dur, pos, rate, true, true);
                } else {
                    N4Air.setPlaybackInfo(0.0, 0.0, 1.0f, false, true);
                }
            } catch (IllegalStateException ignored) {}
            main.postDelayed(this, 500);
        }
    };

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        AirService.start(this);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON | WindowManager.LayoutParams.FLAG_FULLSCREEN);
        getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN
                | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        sv = new SurfaceView(this);
        sv.getHolder().addCallback(this);
        root.addView(sv, new FrameLayout.LayoutParams(-1, -1, Gravity.CENTER));
        hint = new TextView(this);
        hint.setText(Build.MODEL + " — AirPlay Ready\nMirror screen, cast YouTube/Safari video, or stream audio.");
        hint.setTextColor(0xFFB8B0D8);
        hint.setTextSize(22);
        hint.setGravity(Gravity.CENTER);
        root.addView(hint, new FrameLayout.LayoutParams(-1, -1));
        root.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
            @Override public void onLayoutChange(View v, int l, int t, int r, int b, int ol, int ot, int or, int ob) {
                if ((r - l) != (or - ol) || (b - t) != (ob - ot)) applyAspectRatio(videoW, videoH);
            }
        });
        setContentView(root);
        current = this;
        videoW = AirService.lastVideoW;
        videoH = AirService.lastVideoH;
        if (AirService.pendingHlsUrl != null) {
            hlsQueuedUrl = AirService.pendingHlsUrl;
            hlsPendingStart = AirService.pendingHlsStart;
            hint.setVisibility(View.GONE);
        } else {
            setMirroring(AirService.mirroring);
        }
    }

    boolean isHlsActive() { return hlsActive || hlsQueuedUrl != null; }

    void setMirroring(boolean active) {
        if (hint != null) hint.setVisibility((active || hlsActive) ? View.GONE : View.VISIBLE);
        if (active) applyAspectRatio(AirService.lastVideoW, AirService.lastVideoH);
    }

    void playHls(String url, float startPos) {
        if (url == null || url.isEmpty()) return;
        if (!surfaceReady) {
            hlsQueuedUrl = url;
            hlsPendingStart = startPos;
            if (hint != null) hint.setVisibility(View.GONE);
            return;
        }
        hlsQueuedUrl = null;
        stopHls();
        // Detach Rust mirroring decoder so MediaPlayer owns the Surface cleanly.
        N4Air.setSurface(null);
        hlsActive = true;
        hlsPrepared = false;
        hlsPendingStart = startPos;
        if (hint != null) hint.setVisibility(View.GONE);
        try {
            MediaPlayer p = new MediaPlayer();
            mp = p;
            p.setAudioAttributes(new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build());
            p.setDisplay(sv.getHolder());
            p.setScreenOnWhilePlaying(true);
            float g = AirService.lastVolume;
            p.setVolume(g, g);
            p.setOnVideoSizeChangedListener(new MediaPlayer.OnVideoSizeChangedListener() {
                @Override public void onVideoSizeChanged(MediaPlayer m, int w, int h) {
                    if (w > 0 && h > 0) applyAspectRatio(w, h);
                }
            });
            p.setOnPreparedListener(new MediaPlayer.OnPreparedListener() {
                @Override public void onPrepared(MediaPlayer m) {
                    if (mp != m) return;
                    hlsPrepared = true;
                    int durMs = m.getDuration();
                    if (hlsPendingStart > 0.0f && durMs > 0) {
                        int seekMs = hlsPendingStart <= 1.0f
                                ? (int) (durMs * hlsPendingStart)
                                : (int) (hlsPendingStart * 1000.0f);
                        if (seekMs > 0 && seekMs < durMs) m.seekTo(seekMs);
                    }
                    m.start();
                    double dur = durMs > 0 ? durMs / 1000.0 : 0.0;
                    N4Air.setPlaybackInfo(dur, m.getCurrentPosition() / 1000.0, 1.0f, true, true);
                    Log.i(TAG, "hls MediaPlayer started, duration=" + dur + "s");
                }
            });
            p.setOnCompletionListener(new MediaPlayer.OnCompletionListener() {
                @Override public void onCompletion(MediaPlayer m) {
                    if (mp != m) return;
                    Log.i(TAG, "hls MediaPlayer completed");
                    N4Air.setPlaybackInfo(0.0, 0.0, 0.0f, false, false);
                    stopHls();
                    if (!AirService.mirroring) finish();
                }
            });
            p.setOnErrorListener(new MediaPlayer.OnErrorListener() {
                @Override public boolean onError(MediaPlayer m, int what, int extra) {
                    Log.e(TAG, "hls MediaPlayer error what=" + what + " extra=" + extra);
                    N4Air.setPlaybackInfo(0.0, 0.0, 0.0f, false, false);
                    stopHls();
                    return true;
                }
            });
            p.setDataSource(url);
            p.prepareAsync();
            main.removeCallbacks(pollPlayback);
            main.postDelayed(pollPlayback, 500);
            Log.i(TAG, "hls MediaPlayer preparing: " + url);
        } catch (Exception e) {
            Log.e(TAG, "hls play failed: " + e);
            stopHls();
        }
    }

    void scrubHls(float posSec) {
        if (mp != null && hlsPrepared) {
            try { mp.seekTo((int) (posSec * 1000.0f)); } catch (IllegalStateException ignored) {}
        }
    }

    void rateHls(float rate) {
        if (mp != null && hlsPrepared) {
            try {
                if (rate <= 0.0f) { if (mp.isPlaying()) mp.pause(); }
                else { if (!mp.isPlaying()) mp.start(); }
            } catch (IllegalStateException ignored) {}
        }
    }

    void setHlsVolume(float gain) {
        if (mp != null) {
            try { mp.setVolume(gain, gain); } catch (IllegalStateException ignored) {}
        }
    }

    void stopHls() {
        main.removeCallbacks(pollPlayback);
        hlsActive = false;
        hlsPrepared = false;
        hlsQueuedUrl = null;
        if (mp != null) {
            try { mp.stop(); } catch (Exception ignored) {}
            try { mp.release(); } catch (Exception ignored) {}
            mp = null;
        }
        N4Air.setPlaybackInfo(0.0, 0.0, 0.0f, false, false);
        if (hint != null && !AirService.mirroring) hint.setVisibility(View.VISIBLE);
    }

    void applyAspectRatio(int w, int h) {
        if (w <= 0 || h <= 0 || root == null || sv == null) return;
        videoW = w;
        videoH = h;
        int rw = root.getWidth();
        int rh = root.getHeight();
        if (rw <= 0 || rh <= 0) return;
        int tw, th;
        if ((long) rw * h > (long) rh * w) {
            th = rh;
            tw = (int) ((long) rh * w / h);
        } else {
            tw = rw;
            th = (int) ((long) rw * h / w);
        }
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) sv.getLayoutParams();
        if (lp.width != tw || lp.height != th) {
            lp.width = tw;
            lp.height = th;
            lp.gravity = Gravity.CENTER;
            sv.setLayoutParams(lp);
        }
    }

    @Override public void surfaceCreated(SurfaceHolder h) {
        surfaceReady = true;
        if (hlsQueuedUrl != null) {
            String u = hlsQueuedUrl;
            float s = hlsPendingStart;
            hlsQueuedUrl = null;
            playHls(u, s);
        } else if (mp != null && hlsActive) {
            mp.setDisplay(h);
        }
    }

    @Override public void surfaceChanged(SurfaceHolder h, int f, int w, int ht) {
        surfaceReady = true;
        if (!hlsActive && hlsQueuedUrl == null) {
            N4Air.setSurface(h.getSurface());
        }
        applyAspectRatio(videoW, videoH);
    }

    @Override public void surfaceDestroyed(SurfaceHolder h) {
        surfaceReady = false;
        N4Air.setSurface(null);
        if (mp != null) {
            try { mp.setDisplay(null); } catch (Exception ignored) {}
        }
        if (hint != null) hint.setVisibility(View.VISIBLE);
    }

    @Override protected void onDestroy() {
        stopHls();
        if (current == this) current = null;
        super.onDestroy();
    }
}
