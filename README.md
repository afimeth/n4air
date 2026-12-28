# n4air

Native, low-latency **AirPlay screen-mirroring receiver for Android TV boxes**, written in Rust.

Your Mac (or iPhone/iPad) sees the box as an AirPlay display: *Control Center → Screen Mirroring → <your box>*.

- **Rust core.** About 4 MB APK. UxPlay's C protocol library is linked in statically; the Java layer is just the Android shell.
- **Hardware H.264** through `AMediaCodec` with low-latency flags. A frame is rendered as soon as it is decoded, without vsync pacing or a frame queue.
- **AAudio low-latency output** (MMAP when the device allows it). Audio comes in as AAC-ELD when mirroring or ALAC for audio-only. A small resampler in Rust converts 44.1 kHz to the device's native 48 kHz.
- **Jitter buffer sized for real Wi-Fi.** Many laptops' Wi-Fi radios nap for up to about 100 ms. n4air holds about 110 ms of audio so those naps are not heard. A missing packet is skipped after 20 ms instead of stalling the stream until it is resent.
- **Background service.** The receiver lives in a foreground service. The Java layer is about 150 lines for the service, the activity and the boot receiver; everything else is Rust. Until the screen is up, frames since the last keyframe are queued and replayed into a fresh decoder, so the picture starts at once without waiting for a new keyframe. (Moving a running Amlogic codec between surfaces froze the picture, so n4air never does that.)
- **Small footprint.** On a 4-core Amlogic box mirroring 1080p60: about 12 MB PSS and about 0.6 of one core.

## Requirements

- Android 11+ (API 30), **armeabi-v7a** (32-bit ARM userland; this also covers most 64-bit Amlogic/Rockchip TV boxes)
- A hardware H.264 decoder (every TV box has one)
- Same LAN as the sender, with multicast (mDNS) allowed

## Install

Download `n4air.apk` from [Releases](../../releases) and run:

```sh
adb install n4air.apk
```

Open **n4air** once from the launcher. From then on it runs as a background service: it starts at boot, keeps advertising with any app on screen, and brings the video up by itself when you start mirroring. Audio-only AirPlay plays without opening the screen at all.

So the video screen can open by itself from the background, allow *Display over other apps* for n4air. If your TV's settings do not have that option, run `adb shell appops set n4.air SYSTEM_ALERT_WINDOW allow`.
The box appears as its model name. To set your own name, use `N4AIR_NAME`, or build with a different default in `airplay::device_name()`.

## Build

You need the Android SDK with an NDK (tested with r30), build-tools and a platform jar. You also need Rust 1.101 or newer with the `armv7-linux-androideabi` target, plus `cmake`, `make`, `perl`, `curl` and `git`.

```sh
rustup target add armv7-linux-androideabi
ANDROID_HOME=/path/to/sdk ./build.sh       # -> out/n4air.apk
```

`build.sh` does the following:

1. Builds static OpenSSL 3.5.4 and libplist 2.7.0 (`scripts/build-deps.sh`).
2. Fetches [UxPlay](https://github.com/FDH2/UxPlay) at a pinned commit and builds its protocol library, with the patches in `native/patched/` (`scripts/build-airplay.sh`).
3. Builds the Rust crate and packages and signs the APK. It uses a generated debug key unless you set `KEYSTORE` and `KS_PASS`.

## Layout

| Path | What |
|---|---|
| `n4air/java/n4/air/` | Android shell: foreground service (Wi-Fi multicast and low-latency locks), video activity, boot receiver |
| `n4air/src/lib.rs` | JNI entry points, session handling (brings video up or down), status log |
| `n4air/src/airplay.rs` | FFI to the C glue, mDNS name and interface |
| `n4air/src/decoder.rs` | MediaCodec H.264 video path |
| `n4air/src/audio.rs` | AAC-ELD (MediaCodec) and ALAC decoding, AAudio output, jitter ring, resampler |
| `n4air/glue/` | Thin C layer over UxPlay's `raop` API |
| `native/` | CMake build of UxPlay `lib/` for Android, plus patched files (`*.patch` shows each diff) |
| `tools/edid2icc.py` | Makes an ICC display profile from the TV or monitor's EDID (see below) |
| `extras/magisk/` | Optional boot script for rooted boxes: system-wide Wi-Fi low-latency mode |
| `tools/make_art.py` | Renders the launcher banner and icon |

### UxPlay patches

- `mdnsd.c`, `dnssd_mdnsd.c`: choose the LAN interface (`N4_MDNS_IFACE`, default `wlan0`) and host name. On Android, multicast can otherwise go out through a VPN `tun` interface, and `gethostname()` returns `localhost`.
- `httpd.c`, `raop_rtp.c`, `raop_rtp_mirror.c`: retry `select()` on `EINTR`. In an app process, signals interrupt it, and upstream would otherwise end the thread.
- `raop_buffer.c`: wait for a missing audio packet for at most `N4_AUDIO_MAXWAIT_MS` (default 20 ms), then skip it.

## Colour: ICC profile from EDID

AirPlay does not carry colour profiles. For accurate colour, give macOS a profile of the panel behind the box:

```sh
adb shell cat /sys/class/amhdmitx/amhdmitx0/rawedid > edid.hex   # Amlogic; Linux: /sys/class/drm/*/edid
python3 tools/edid2icc.py edid.hex display.icc
cp display.icc ~/Library/ColorSync/Profiles/
```

Then, while you are mirroring: *System Settings → Displays → <box> → Colour profile*. The profile is built from the EDID's chromaticity and gamma, which are the manufacturer's nominal values, not a measured calibration.

## Tips

- Use the TV's native mode. n4air asks the sender for 1920x1080@60.
- Wi-Fi jitter usually comes from the sender's radio. Ethernet on either end helps most.
- `adb logcat -s n4air` prints a status line every 5 s: fps, dropped frames, audio ring level, underruns, arrival gaps and skipped packets.

## License

GPL-3.0-or-later, because n4air links and patches [UxPlay](https://github.com/FDH2/UxPlay) (GPL-3.0).
AirPlay is a trademark of Apple Inc. This project is not affiliated with or endorsed by Apple.
