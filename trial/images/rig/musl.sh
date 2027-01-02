#!/usr/bin/env bash
# Builds both programs for musl Linux, as build/<program>-<arch>-linux-musl.
#
#     musl.sh <aarch64|x86_64> <sysroot> <AWS-LC archive>
#
# ../awslc/musl makes the sysroot and the archive. BLOOD_CC has to name a Clang that links with LLD.
#
# Blood 0.0.28's tls.awslc names no musl archive, and refuses a target it has none for. So this
# builds from a copy of the workspace that holds the packages themselves, where tls.awslc's
# manifest takes AWS-LC from a folder inside it. Nothing else in the packages changes.
set -euo pipefail
arch=$1 sysroot=$(cd "$2" && pwd) archive=$3
here=$(cd "$(dirname "$0")/.." && pwd)
packages=${BLOOD_PKG_CACHE:-$HOME/.cache/blood/v1/pkgs}
copy=$(mktemp -d)
trap 'rm -rf "$copy"' EXIT
unset SDKROOT DEVELOPER_DIR MACOSX_DEPLOYMENT_TARGET

cp -R "$here"/{picture,picture_curl,picture_awslc} "$copy"
members='"picture", "picture_curl", "picture_awslc"'
while read -r hash path; do
  mkdir -p "$copy/$path"
  cp -R "$packages/$hash/." "$copy/$path"
  chmod -R u+w "$copy/$path"
  members+=", \"$path\""
done < <(awk -F'"' '/^ *hash:/ { sub("blake3:", "", $2); hash = $2 } /^ *path:/ { print hash, $2 }' "$here/package.lock" | sort -k2)

echo "Workspace { members: [$members], toolchain: \"0.0.28\" }" >"$copy/workspace.blood"
perl -pi -e 's/, source: \.Blood//' "$copy/picture_awslc/package.blood"
perl -0pi -e 's/\n        archives: \[.*?\n        \]//s;
  s/(c_sources: \["tls_shim.c"\])/$1\n            include_dirs: ["awslc\/include"]\n            lib_dirs: ["awslc\/lib"]/' \
  "$copy/pkg/tls/awslc/package.blood"
mkdir "$copy/pkg/tls/awslc/awslc"
tar -xzf "$archive" -C "$copy/pkg/tls/awslc/awslc" --strip-components 1

mkdir -p "$here/build"
cd "$copy"
for program in picture_curl picture_awslc; do
  BLOOD_MUSL_SYSROOT="$sysroot" blood build "$program.main" \
    --target "$arch-unknown-linux-musl" -o "$here/build/$program-$arch-linux-musl"
done
