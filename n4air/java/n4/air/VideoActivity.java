package n4.air;

import android.app.Activity;
import android.graphics.Color;
import android.os.Bundle;
import android.view.Gravity;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.TextView;

/** Full-screen video surface. Opening it from the launcher also starts the service. */
public final class VideoActivity extends Activity implements SurfaceHolder.Callback {
    static volatile VideoActivity current;
    private TextView hint;

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        AirService.start(this);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON | WindowManager.LayoutParams.FLAG_FULLSCREEN);
        getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_FULLSCREEN
                | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        SurfaceView sv = new SurfaceView(this);
        sv.getHolder().addCallback(this);
        root.addView(sv);
        hint = new TextView(this);
        hint.setText("n4air is running in the background.\nMirror your screen from a Mac, iPhone or iPad.");
        hint.setTextColor(0xFFB8B0D8);
        hint.setTextSize(22);
        hint.setGravity(Gravity.CENTER);
        root.addView(hint, new FrameLayout.LayoutParams(-1, -1));
        setContentView(root);
        current = this;
    }

    @Override public void surfaceCreated(SurfaceHolder h) {}
    @Override public void surfaceChanged(SurfaceHolder h, int f, int w, int ht) { N4Air.setSurface(h.getSurface()); hint.setVisibility(View.GONE); }
    @Override public void surfaceDestroyed(SurfaceHolder h) { N4Air.setSurface(null); hint.setVisibility(View.VISIBLE); }

    @Override protected void onDestroy() {
        if (current == this) current = null;
        super.onDestroy();
    }
}
