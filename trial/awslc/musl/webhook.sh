#!/bin/sh
# Builds the webhook program for musl Linux against the AWS-LC that build.sh made.
# Usage: webhook.sh <x86_64|aarch64> <fetched folder> <output folder>
#
# Blood 0.0.28 cannot name a musl archive in a manifest, and its crypto.awslc refuses a target it
# has no archive for. So this builds from a copy of the workspace that also holds Blood's own crypto
# and crypto.awslc. Only the second one's manifest is changed, to take AWS-LC from a folder inside it.
# Needs blood, and BLOOD_CC naming a Clang that links with LLD.
set -eu
arch=$1
here=$(cd "$(dirname "$0")" && pwd)
fetched=$(cd "$2" && pwd)
out=$(cd "$3" && pwd)
case $arch in
  x86_64) target=linux-x64-musl ;;
  aarch64) target=linux-arm64-musl ;;
esac
packages=${BLOOD_PKG_CACHE:-$HOME/.cache/blood/v1/pkgs}
crypto=$packages/af00622aba5fb0bfcf51ee42ca4ca2c5e69a596cde2d53a7b727f53084a3a581
crypto_awslc=$packages/522945444fa4dda4330c6cc7ae03d30b7dbd21d214aa90d0427304e9a1f42231

copy=$out/webhook-$arch
rm -rf "$copy" && mkdir "$copy"
cp -R "$here/../workspace.blood" "$here/../webhook" "$copy/"
cp -R "$crypto" "$copy/crypto"
mkdir "$copy/crypto_awslc"
cp "$crypto_awslc"/*.blood "$crypto_awslc"/*.c "$copy/crypto_awslc/"
chmod -R u+w "$copy"
(cd "$copy" && patch -p1 < "$here/workspace.patch")
mkdir "$copy/crypto_awslc/awslc"
tar -xzf "$out/awslc-5.19.0-1-$target.tar.gz" -C "$copy/crypto_awslc/awslc" --strip-components 1

cd "$copy/webhook"
BLOOD_MUSL_SYSROOT="$fetched/sysroot-$arch" \
  blood build webhook.main --target "$arch-unknown-linux-musl" -o "$out/webhook-$target"
