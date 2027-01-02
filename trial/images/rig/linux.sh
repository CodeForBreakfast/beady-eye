#!/usr/bin/env bash
# Runs the rig on a program built for Linux, in a virtual machine with no network card.
#
#     linux.sh <aarch64|x86_64> <certificates> <program> [<rig option>...]
#
# Needs a Mac on Apple silicon, and Nix. The kernel, Python, curl and QEMU come from the nixpkgs
# this repository pins, and nothing is built. x86_64 runs under emulation.
set -euo pipefail
arch=$1 certificates=$2 program=$3
shift 3
here=$(cd "$(dirname "$0")" && pwd)
flake="git+file://$(git -C "$here" rev-parse --show-toplevel)"
made=$(cd "$(mktemp -d)" && pwd -P)
trap 'chmod -R u+w "$made" && rm -rf "$made"' EXIT

fetched() {
  nix build --impure --no-link --print-out-paths --max-jobs 0 --expr \
    "with (builtins.getFlake \"$flake\").inputs.nixpkgs.legacyPackages.$1; [ $2 ]" 2>/dev/null
}
tools=$(fetched "$arch-linux" 'python3 curl.bin busybox')
kernel=$(fetched "$arch-linux" linuxPackages.kernel | grep -v -e '-dev$' -e '-modules$')
qemu=$(fetched aarch64-darwin qemu)
find_in() { printf '%s\n' "$tools" | grep -e "$1"; }

root=$made/root
mkdir -p "$root"/{nix/store,proc,sys,dev,tmp,etc,rig,bin}
# shellcheck disable=SC2046
cp -R $(nix path-info -r $tools) "$root/nix/store/"
cp "$here/rig.py" "$program" "$root/rig/"
cp -R "$certificates" "$root/rig/certificates"
echo '127.0.0.1 localhost' >"$root/etc/hosts"
mkdir -p "$root/etc/ssl/certs"
cp "$certificates/trusted.pem" "$root/etc/ssl/certs/ca-certificates.crt"
busybox=$(find_in busybox)/bin
options=${*@Q}
cat >"$root/init" <<INIT
#!$busybox/sh
export PATH=$busybox:$(find_in python3)/bin:$(find_in curl)/bin HOME=/tmp
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev; mount -t tmpfs tmp /tmp
ip link set lo up
echo "on \$(uname -sm), with \$(curl --version | head -1)"
python3 /rig/rig.py --certificates /rig/certificates $options /rig/$(basename "$program")
echo "the rig exited \$?"
poweroff -f
INIT
chmod +x "$root/init"
chmod -R u+w "$root"
(cd "$root" && find . | cpio -o -H newc 2>/dev/null) | gzip -1 >"$made/initrd"

case $arch in
aarch64) machine=(qemu-system-aarch64 -M virt -accel hvf -cpu host) console=ttyAMA0 image=Image ;;
x86_64) machine=(qemu-system-x86_64 -M q35 -accel 'tcg,thread=multi' -cpu max) console=ttyS0 image=bzImage ;;
esac

# QEMU reads the kernel, the initrd and its own files, and reaches nothing else but a folder for
# its temporary files.
mkdir "$made/temporary"
cat >"$made/profile" <<PROFILE
(version 1)
(allow default)
(deny network*)
(deny mach-lookup)
(deny signal)
(allow signal (target same-sandbox))
(deny process-info*)
(allow process-info* (target same-sandbox))
(deny mach-task-name)
(allow mach-task-name (target same-sandbox))
(deny ipc-posix-shm*)
(deny ipc-sysv-shm)
(deny file-read* (subpath "/Users") (subpath "/Volumes") (subpath "/cores") (subpath "/private/tmp")
  (subpath "/private/var") (subpath "/Library/Caches") (subpath "/Library/Logs") (subpath "/opt"))
(allow file-read-metadata (path-ancestors "$made/initrd"))
(allow file-read* (literal "$made/initrd"))
(deny file-read* file-ioctl (regex #"^/dev/tty"))
(deny file-write*)
(allow file-write* (literal "/dev/null"))
(allow file-read* file-write* (subpath "$made/temporary"))
PROFILE
cd /
env -i TMPDIR="$made/temporary" /usr/bin/sandbox-exec -f "$made/profile" "$qemu/bin/${machine[0]}" "${machine[@]:1}" \
  -smp 4 -m 3G -nographic -nic none -no-reboot -kernel "$kernel/$image" -initrd "$made/initrd" \
  -append "console=$console quiet panic=-1" </dev/null 2>&1 | tr -d '\r' | cat
