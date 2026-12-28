#!/bin/sh
# Static OpenSSL + libplist for armeabi-v7a into deps/prefix.
set -eu
. "$(dirname "$0")/env.sh"
mkdir -p "$ROOT/deps/src" "$PREFIX"; cd "$ROOT/deps/src"
[ -f openssl.tar.gz ] || curl -fsSL -o openssl.tar.gz https://github.com/openssl/openssl/releases/download/openssl-3.5.4/openssl-3.5.4.tar.gz
[ -f plist.tar.bz2 ]  || curl -fsSL -o plist.tar.bz2  https://github.com/libimobiledevice/libplist/releases/download/2.7.0/libplist-2.7.0.tar.bz2
sha256sum -c <<'SUMS'
967311f84955316969bdb1d8d4b983718ef42338639c621ec4c34fddef355e99  openssl.tar.gz
7ac42301e896b1ebe3c654634780c82baa7cb70df8554e683ff89f7c2643eb8b  plist.tar.bz2
SUMS
[ -f "$PREFIX/lib/libcrypto.a" ] || {
  rm -rf openssl-3.5.4 && tar xzf openssl.tar.gz && cd openssl-3.5.4
  # OpenSSL compiles its install prefix into libcrypto, so give it a neutral one and stage the files.
  ./Configure android-arm -D__ANDROID_API__="$API" no-shared no-tests no-docs \
    --prefix=/usr/local --openssldir=/usr/local/ssl --libdir=lib
  make -j"$(nproc)" && make install_sw DESTDIR="$PWD/stage" && cp -a stage/usr/local/. "$PREFIX/" && cd ..
}
[ -f "$PREFIX/lib/libplist-2.0.a" ] || {
  rm -rf libplist-2.7.0 && tar xjf plist.tar.bz2 && cd libplist-2.7.0
  ./configure --host=armv7a-linux-androideabi --build="$(uname -m)-pc-linux-gnu" \
    CC=armv7a-linux-androideabi$API-clang CXX=armv7a-linux-androideabi$API-clang++ \
    AR=llvm-ar RANLIB=llvm-ranlib STRIP=llvm-strip \
    --prefix="$PREFIX" --enable-static --disable-shared --without-cython
  make -j"$(nproc)" && make install && cd ..
}
echo "deps ready in $PREFIX"
