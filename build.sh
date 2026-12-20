#!/bin/sh
# Full build: deps -> UxPlay protocol lib -> Rust NativeActivity -> signed APK in out/n4air.apk
set -eu
ROOT=$(cd "$(dirname "$0")" && pwd); . "$ROOT/scripts/env.sh"
[ -f "$PREFIX/lib/libplist-2.0.a" ] || sh "$ROOT/scripts/build-deps.sh"
[ -f "$ROOT/build/arm32/libairplay.a" ] || sh "$ROOT/scripts/build-airplay.sh"
cd "$ROOT/n4air"
CLANG=$NDKBIN/armv7a-linux-androideabi$API-clang
mkdir -p .cargo && cat > .cargo/config.toml <<CFG
[build]
target = "armv7-linux-androideabi"
[target.armv7-linux-androideabi]
linker = "$CLANG"
ar = "$NDKBIN/llvm-ar"
[env]
CC_armv7_linux_androideabi = "$CLANG"
AR_armv7_linux_androideabi = "$NDKBIN/llvm-ar"
CFG
cargo build --release
OUT=$ROOT/out; rm -rf "$OUT" && mkdir -p "$OUT/apk/lib/armeabi-v7a"
cp target/armv7-linux-androideabi/release/libn4air.so "$OUT/apk/lib/armeabi-v7a/"
mkdir -p "$OUT/cls" "$OUT/dex"
"$BUILD_TOOLS/aapt2" compile --dir res -o "$OUT/res.zip"
"$BUILD_TOOLS/aapt2" link -o "$OUT/base.apk" --manifest AndroidManifest.xml -I "$PLATFORM_JAR" "$OUT/res.zip"
javac --release 11 -nowarn -cp "$PLATFORM_JAR" -d "$OUT/cls" $(find java -name '*.java')
"$BUILD_TOOLS/d8" --release --min-api "$API" --lib "$PLATFORM_JAR" --output "$OUT/dex" $(find "$OUT/cls" -name '*.class')
(cd "$OUT/apk" && zip -q -r -0 ../base.apk lib) && (cd "$OUT/dex" && zip -q ../base.apk classes.dex)
"$BUILD_TOOLS/zipalign" -f -p 4 "$OUT/base.apk" "$OUT/aligned.apk"
KS=${KEYSTORE:-$ROOT/debug.keystore}
[ -f "$KS" ] || keytool -genkeypair -keystore "$KS" -storepass android -keypass android \
    -alias n4air -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=n4air debug" >/dev/null 2>&1
"$BUILD_TOOLS/apksigner" sign --ks "$KS" --ks-pass pass:${KS_PASS:-android} --key-pass pass:${KS_PASS:-android} \
    --out "$OUT/n4air.apk" "$OUT/aligned.apk"
rm -rf "$OUT/base.apk" "$OUT/aligned.apk" "$OUT/n4air.apk.idsig" "$OUT/apk" "$OUT/cls" "$OUT/dex" "$OUT/res.zip"
echo "built $OUT/n4air.apk ($(du -h "$OUT/n4air.apk" | cut -f1))"
