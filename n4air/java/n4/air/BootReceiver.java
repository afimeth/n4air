package n4.air;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Start the receiver service at boot. */
public final class BootReceiver extends BroadcastReceiver {
    @Override public void onReceive(Context c, Intent i) { AirService.start(c); }
}
