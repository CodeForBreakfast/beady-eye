#!/bin/sh
# Unpacks the Linux kernel that virtual-machine.sh boots, from Alpine 3.23's packages.
# Usage: kernel.sh <x86_64|aarch64> <new folder>
set -eu
arch=$1
sums=$(cd "$(dirname "$0")" && pwd)/kernel.sha256
package=linux-virt-6.18.71-r0.apk

mkdir "$2" && cd "$2"
curl -fsSLO "https://dl-cdn.alpinelinux.org/alpine/v3.23/main/$arch/$package"
grep " $arch/$package" "$sums" | sed "s| $arch/| |" | shasum -a 256 -c -
tar -xzf "$package" boot/vmlinuz-virt
