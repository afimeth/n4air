#!/system/bin/sh
# Optional (rooted boxes): start n4air at boot. Copy to /data/adb/service.d/ and chmod 755.
until [ "$(getprop sys.boot_completed)" = 1 ]; do sleep 2; done
sleep 15
am start -n n4.air/android.app.NativeActivity
