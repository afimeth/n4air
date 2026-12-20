#!/system/bin/sh
# Optional (rooted boxes): keep Wi-Fi in low-latency mode (no power-save naps that add audio/video jitter).
until [ "$(getprop sys.boot_completed)" = 1 ]; do sleep 2; done
sleep 10
cmd wifi force-low-latency-mode enabled
