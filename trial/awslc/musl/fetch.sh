#!/bin/sh
# Fetches everything build.sh needs into a new folder, and runs none of it.
# Usage: fetch.sh <new folder>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir "$1" && cd "$1"

packaging=9574f96ae7013fd1a25f23340703655fb36c97d2
awslc=99ba05918ab9a80159d7404f8aefc2c21fb668ed
argon2=62358ba2123abd17fccf2a108a301d4b52c01a7c

clone() {
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$2" "$1" "$4"
  test "$(git -C "$4" rev-parse HEAD)" = "$3"
}
clone https://github.com/anomalyco/awslc.git v5.19.0-1 "$packaging" packaging
git -C packaging apply "$here/packaging.patch"
clone https://github.com/aws/aws-lc.git v5.19.0 "$awslc" src/aws-lc
clone https://github.com/P-H-C/phc-winner-argon2.git 20190702 "$argon2" src/argon2

for arch in x86_64 aarch64; do
  "$here/sysroot.sh" "$arch" "sysroot-$arch"
  "$here/kernel.sh" "$arch" "kernel-$arch"
done
cp "$here/toolchain.cmake" .
