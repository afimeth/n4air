# Shared build settings. Override any of these from the environment.
: "${ANDROID_HOME:=${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
: "${ANDROID_NDK_HOME:=$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -1)}"
: "${API:=30}"                      # minSdk; Android 11+
: "${BUILD_TOOLS:=$(ls -d "$ANDROID_HOME"/build-tools/* 2>/dev/null | sort -V | tail -1)}"
: "${PLATFORM_JAR:=$(ls -d "$ANDROID_HOME"/platforms/android-*/android.jar 2>/dev/null | sort -V | tail -1)}"
UXPLAY_REPO=https://github.com/FDH2/UxPlay.git
UXPLAY_COMMIT=026f9ba0a59d41002958e32f594c50d4be12c687
NDKBIN=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
: "${ROOT:=$(cd "$(dirname "$0")/.." && pwd)}"
PREFIX=$ROOT/deps/prefix
export ANDROID_HOME ANDROID_NDK_HOME ANDROID_NDK_ROOT="$ANDROID_NDK_HOME" API PATH="$NDKBIN:$PATH"
[ -d "$NDKBIN" ] || { echo "NDK not found; set ANDROID_NDK_HOME" >&2; exit 1; }
