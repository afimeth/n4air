#!/bin/sh
# Fetch UxPlay at the pinned commit and build its protocol lib (with native/patched/*) for armeabi-v7a.
set -eu
. "$(dirname "$0")/env.sh"
U=$ROOT/third_party/UxPlay
if [ ! -d "$U/.git" ]; then git clone -q "$UXPLAY_REPO" "$U"; fi
git -C "$U" fetch -q origin "$UXPLAY_COMMIT" 2>/dev/null || true
git -C "$U" checkout -q "$UXPLAY_COMMIT"
cmake -S "$ROOT/native" -B "$ROOT/build/arm32" -G "Unix Makefiles" \
  -DCMAKE_TOOLCHAIN_FILE="$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake" \
  -DANDROID_ABI=armeabi-v7a -DANDROID_PLATFORM=android-"$API" -DANDROID_STL=none \
  -DCMAKE_BUILD_TYPE=Release >/dev/null
cmake --build "$ROOT/build/arm32" -j"$(nproc)" >/dev/null
echo "built $ROOT/build/arm32/libairplay.a"
