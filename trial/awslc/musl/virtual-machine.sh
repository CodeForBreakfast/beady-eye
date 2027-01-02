#!/bin/sh
# Runs a static musl program in a virtual machine with no network, no disk and nothing else in it.
# Usage: virtual-machine.sh <x86_64|aarch64> <fetched folder> <program> [<argument>...]
#
# The kernel panics once the program ends, which is how the machine stops. The panic gives the
# program's exit status as 0x<status>00. Set ACCEL to hvf or kvm to run on the real processor, which
# has to be of the same kind. Without it, the processor is emulated.
set -eu
arch=$1 kernel=$2/kernel-$1/boot/vmlinuz-virt program=$3
shift 3
case $arch in
  x86_64) machine=q35 console=ttyS0 ;;
  aarch64) machine=virt console=ttyAMA0 ;;
esac
accel=${ACCEL:-tcg}
if [ "$accel" = tcg ]; then cpu=max; else cpu=host; fi

initrd=$(mktemp)
trap 'rm -f "$initrd"' EXIT
python3 "$(dirname "$0")/initrd.py" "$program" "$initrd"
"qemu-system-$arch" -M "$machine" -accel "$accel" -cpu "$cpu" -m 512 -nodefaults -nic none \
  -display none -serial stdio -no-reboot -kernel "$kernel" -initrd "$initrd" \
  -append "console=$console quiet panic=-1 -- $*" < /dev/null
