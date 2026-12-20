package n4.air;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;

/** Foreground service: keeps the AirPlay receiver advertising with no activity on screen. */
public final class AirService extends Service {
    static volatile AirService instance;
    private static final String CH = "n4air";
    private final Handler main = new Handler(Looper.getMainLooper());
    private WifiManager.MulticastLock mcast;
    private WifiManager.WifiLock lowLat;

    static void start(Context c) {
        Intent i = new Intent(c, AirService.class);
        if (Build.VERSION.SDK_INT >= 26) c.startForegroundService(i); else c.startService(i);
    }

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CH, "AirPlay receiver", NotificationManager.IMPORTANCE_MIN));
        Notification n = new Notification.Builder(this, CH)
                .setSmallIcon(android.R.drawable.ic_menu_slideshow)
                .setContentTitle("n4air")
                .setContentText("AirPlay receiver is ready")
                .setOngoing(true).build();
        if (Build.VERSION.SDK_INT >= 29) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        else startForeground(1, n);
        WifiManager wm = (WifiManager) getApplicationContext().getSystemService(WIFI_SERVICE);
        // Wi-Fi drivers drop multicast (mDNS) for apps without a MulticastLock.
        mcast = wm.createMulticastLock("n4air");
        mcast.setReferenceCounted(false);
        mcast.acquire();
        // No power-save naps: otherwise the AP delivers our packets in ~100 ms bursts.
        lowLat = wm.createWifiLock(Build.VERSION.SDK_INT >= 29 ? 4 : WifiManager.WIFI_MODE_FULL_HIGH_PERF, "n4air-lowlatency");
        lowLat.setReferenceCounted(false);
        lowLat.acquire();
        N4Air.start(getFilesDir().getAbsolutePath(), "");
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) { return START_STICKY; }

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public void onDestroy() {
        instance = null;
        if (mcast != null) mcast.release();
        if (lowLat != null) lowLat.release();
        super.onDestroy();
    }

    void onMirror(final int state) {
        main.post(new Runnable() { public void run() {
            if (state == 1) {
                Intent i = new Intent(AirService.this, VideoActivity.class)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP);
                startActivity(i);
            } else {
                VideoActivity a = VideoActivity.current;
                if (a != null) a.finish();
            }
        }});
    }
}
