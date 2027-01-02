#!/bin/sh
# Builds AWS-LC for musl Linux from what fetch.sh fetched, with no network.
# Usage: build.sh <x86_64|aarch64> <fetched folder> <output folder>
#
# Needs clang, lld, llvm-ar, llvm-nm, cmake, ninja, go, perl, python3 and git on PATH.
set -eu
arch=$1
fetched=$(cd "$2" && pwd)
mkdir -p "$3/$arch" && out=$(cd "$3" && pwd)
case $arch in
  x86_64) target=linux-x64-musl ;;
  aarch64) target=linux-arm64-musl ;;
esac

export MUSL_ARCH="$arch" MUSL_SYSROOT="$fetched/sysroot-$arch"
export MUSL_TOOLCHAIN_FILE="$fetched/toolchain.cmake"
export HOME="$out/$arch" GOCACHE="$out/$arch/go" GOFLAGS=-mod=readonly GOPROXY=off GOTOOLCHAIN=local

# The packaging's smoke test takes its compiler from CC.
printf '#!/bin/sh\nexec clang --target=%s-alpine-linux-musl --sysroot="%s" -fuse-ld=lld "$@"\n' \
  "$arch" "$MUSL_SYSROOT" > "$out/$arch/cc"
chmod +x "$out/$arch/cc"

# CMake writes one header into AWS-LC's own source folder.
rm -rf "$out/$arch/src"
cp -R "$fetched/src" "$out/$arch/src"
CC="$out/$arch/cc" python3 "$fetched/packaging/scripts/build.py" \
  --target "$target" --skip-fetch --work-dir "$out/$arch" --out-dir "$out"
(cd "$out" && shasum -a 256 "awslc-5.19.0-1-$target.tar.gz")
