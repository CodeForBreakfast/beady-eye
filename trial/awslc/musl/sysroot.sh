#!/bin/sh
# Unpacks a musl sysroot for one architecture from Alpine 3.23's packages.
# Usage: sysroot.sh <x86_64|aarch64> <new folder>
set -eu
arch=$1
sums=$(cd "$(dirname "$0")" && pwd)/alpine.sha256
mirror=https://dl-cdn.alpinelinux.org/alpine/v3.23/main/$arch

mkdir "$2"
root=$(cd "$2" && pwd)
mkdir "$root/packages" && cd "$root/packages"
for package in musl-1.2.5-r25 musl-dev-1.2.5-r25 linux-headers-6.16.12-r0 \
  libstdc++-dev-15.2.0-r2 gcc-15.2.0-r2; do
  curl -fsSLO "$mirror/$package.apk"
done
grep " $arch/" "$sums" | sed "s| $arch/| |" | shasum -a 256 -c -
for package in musl-*.apk linux-headers-*.apk libstdc++-dev-*.apk; do
  tar -xzf "$package" -C "$root" --exclude '.*'
done

# Blood looks for GCC's startup files and libgcc beside musl's own, and nowhere else.
gcc=usr/lib/gcc/$arch-alpine-linux-musl/15.2.0
for file in crtbeginT.o crtbegin.o crtbeginS.o crtend.o crtendS.o libgcc.a libgcc_eh.a; do
  tar -xzf gcc-15.2.0-r2.apk -C "$root" "$gcc/$file"
  cp "$root/$gcc/$file" "$root/usr/lib/"
done
