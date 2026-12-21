package n4.air;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;

/** Foreground service: keeps AirPlay advertising, manages AudioFocus, WakeLock, Wi-Fi locks and HLS playback. */
public final class AirService extends Service {
    static volatile AirService instance;
    static volatile int lastVideoW = 1920;
    static volatile int lastVideoH = 1080;
    static volatile boolean mirroring = false;
    static volatile String pendingHlsUrl = null;
    static volatile float pendingHlsStart = 0f;
    static volatile float lastVolume = 1.0f;

    private static final String CH = "n4air";
    private final Handler main = new Handler(Looper.getMainLooper());
    private WifiManager.MulticastLock mcast;
    private WifiManager.WifiLock lowLat;
    private PowerManager.WakeLock wakeLock;
    private AudioManager audioManager;
    private AudioFocusRequest focusReq;
    private boolean hasFocus = false;

    static void start(Context c) {
        Intent i = new Intent(c, AirService.class);
        if (Build.VERSION.SDK_INT >= 26) c.startForegroundService(i); else c.startService(i);
    }

    private Notification buildNotif(String text) {
        return new Notification.Builder(this, CH)
                .setSmallIcon(android.R.drawable.ic_menu_slideshow)
                .setContentTitle("n4air")
                .setContentText(text)
                .setOngoing(true).build();
    }

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CH, "AirPlay receiver", NotificationManager.IMPORTANCE_MIN));
        Notification n = buildNotif("AirPlay receiver is ready (" + Build.MODEL + ")");
        if (Build.VERSION.SDK_INT >= 29) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        else startForeground(1, n);

        WifiManager wm = (WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE);
        mcast = wm.createMulticastLock("n4air");
        mcast.setReferenceCounted(false);
        mcast.acquire();
        lowLat = wm.createWifiLock(Build.VERSION.SDK_INT >= 29 ? 4 : WifiManager.WIFI_MODE_FULL_HIGH_PERF, "n4air-lowlatency");
        lowLat.setReferenceCounted(false);
        lowLat.acquire();

        PowerManager pm = (PowerManager) getSystemService(POWER_SERVICE);
        if (pm != null) {
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "n4air:session");
            wakeLock.setReferenceCounted(false);
        }
        audioManager = (AudioManager) getSystemService(AUDIO_SERVICE);
        if (Build.VERSION.SDK_INT >= 26) {
            AudioAttributes attrs = new AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build();
            focusReq = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(attrs)
                    .setOnAudioFocusChangeListener(new AudioManager.OnAudioFocusChangeListener() {
                        @Override public void onAudioFocusChange(int change) {}
                    })
                    .build();
        }
        N4Air.start(getFilesDir().getAbsolutePath(), "");
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) { return START_STICKY; }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public void onDestroy() {
        instance = null;
        releaseSessionLocks();
        if (mcast != null) mcast.release();
        if (lowLat != null) lowLat.release();
        super.onDestroy();
    }

    private void acquireSessionLocks() {
        if (wakeLock != null && !wakeLock.isHeld()) wakeLock.acquire();
        if (audioManager != null && !hasFocus) {
            int res = (Build.VERSION.SDK_INT >= 26 && focusReq != null)
                    ? audioManager.requestAudioFocus(focusReq)
                    : audioManager.requestAudioFocus(null, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN);
            hasFocus = (res == AudioManager.AUDIOFOCUS_REQUEST_GRANTED);
        }
    }

    private void releaseSessionLocks() {
        if (wakeLock != null && wakeLock.isHeld()) wakeLock.release();
        if (audioManager != null && hasFocus) {
            if (Build.VERSION.SDK_INT >= 26 && focusReq != null) audioManager.abandonAudioFocusRequest(focusReq);
            else audioManager.abandonAudioFocus(null);
            hasFocus = false;
        }
    }

    void onSession(final int active, final String label) {
        main.post(new Runnable() { public void run() {
            NotificationManager nm = getSystemService(NotificationManager.class);
            if (active == 1) {
                acquireSessionLocks();
                String txt = (label != null && !label.isEmpty()) ? ("Connected: " + label) : "AirPlay active";
                if (nm != null) nm.notify(1, buildNotif(txt));
            } else {
                releaseSessionLocks();
                if (nm != null) nm.notify(1, buildNotif("AirPlay receiver is ready (" + Build.MODEL + ")"));
            }
        }});
    }

    void onMirror(final int state) {
        mirroring = (state == 1);
        main.post(new Runnable() { public void run() {
            if (state == 1) {
                pendingHlsUrl = null;
                Intent i = new Intent(AirService.this, VideoActivity.class)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
                startActivity(i);
                VideoActivity a = VideoActivity.current;
                if (a != null) {
                    a.stopHls();
                    a.setMirroring(true);
                }
            } else {
                VideoActivity a = VideoActivity.current;
                if (a != null && !a.isHlsActive()) {
                    a.setMirroring(false);
                    a.finish();
                }
            }
        }});
    }

    void onVideoSize(final int w, final int h) {
        lastVideoW = w;
        lastVideoH = h;
        main.post(new Runnable() { public void run() {
            VideoActivity a = VideoActivity.current;
            if (a != null) a.applyAspectRatio(w, h);
        }});
    }

    void onVideoPlay(final String url, final float startPos) {
        mirroring = false;
        pendingHlsUrl = url;
        pendingHlsStart = startPos;
        main.post(new Runnable() { public void run() {
            Intent i = new Intent(AirService.this, VideoActivity.class)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            startActivity(i);
            VideoActivity a = VideoActivity.current;
            if (a != null) a.playHls(url, startPos);
        }});
    }

    void onVideoScrub(final float pos) {
        main.post(new Runnable() { public void run() {
            VideoActivity a = VideoActivity.current;
            if (a != null) a.scrubHls(pos);
        }});
    }

    void onVideoRate(final float rate) {
        main.post(new Runnable() { public void run() {
            VideoActivity a = VideoActivity.current;
            if (a != null) a.rateHls(rate);
        }});
    }

    void onVideoStop() {
        pendingHlsUrl = null;
        main.post(new Runnable() { public void run() {
            VideoActivity a = VideoActivity.current;
            if (a != null) {
                a.stopHls();
                if (!mirroring) a.finish();
            }
        }});
    }

    void onVolume(final float gain) {
        lastVolume = gain;
        main.post(new Runnable() { public void run() {
            VideoActivity a = VideoActivity.current;
            if (a != null) a.setHlsVolume(gain);
        }});
    }
}
