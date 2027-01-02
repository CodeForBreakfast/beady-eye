# AWS-LC through Blood

A small program, written for Blood 0.0.28, that checks the signature on a GitHub webhook delivery. The HMAC-SHA256 comes from AWS-LC through Blood's `crypto.awslc` package. The programs that fetch a picture over HTTPS are in [`../images`](../images).

The program builds for all four targets. Each row says how far it was run.

| Target | AWS-LC from | Run |
|---|---|---|
| macOS arm64 | Blood's published archive | Yes, with its tests |
| macOS x86-64 | Blood's published archive | No, only built |
| musl x86-64 | Built here | Yes, on a real processor |
| musl arm64 | Built here | Yes, in a virtual machine on a real processor |

## What it does

- `webhook check <secret> <signature>` says whether a signature is right for the body on standard input.
- `webhook hmac <key in hexadecimal>` prints the HMAC-SHA256 of standard input.
- `webhook prove` checks the build against known answers, and exits with 0 if they all hold. One of them is a digest over 2,412 keys and messages of many lengths, which `many_lengths.py` works out with Python's `hmac`.
- `webhook time` shows whether each comparison's time depends on where two values differ.

## The comparison in constant time

`crypto.awslc` offers no comparison in Blood 0.0.28, and the one in Blood's standard library is Blood's own unaudited code. Blood [has since merged](https://github.com/anomalyco/blood/pull/15139) a `crypto.ct_eq` that calls AWS-LC's. Until a release carries it, two others work on every target that was run:

- **`same` takes the HMAC of both values under a fresh random key and compares the results.** It needs only Blood's packages. `signed` uses it.
- **`same_by_memcmp` calls AWS-LC's `CRYPTO_memcmp`.** It is simpler and faster, but it needs a one-function binding of our own to a name inside the archive.

These are the median nanoseconds for two values of 4,096 bytes, from `webhook time` on macOS arm64. An x86-64 processor running Linux showed the same pattern. The ordinary comparison is there to show that the measurement can see one that stops early.

| Comparison | Same | First byte differs | Last byte differs |
|---|---|---|---|
| Ordinary `==` | 184 | 10 | 182 |
| `CRYPTO_memcmp` | 153 | 156 | 153 |
| HMACs under a fresh key | 9125 | 9122 | 9114 |

## Size

The second column is the same program with Blood's own HMAC in place of AWS-LC, to show what AWS-LC adds.

| Target | With AWS-LC | Without | Added |
|---|---|---|---|
| macOS arm64 | 915,792 | 219,064 | 696,728 |
| macOS x86-64 | 1,770,000 | 218,944 | 1,551,056 |
| musl x86-64 | 1,267,824 | 234,792 | 1,033,032 |
| musl arm64 | 562,920 | 212,704 | 350,216 |

## Building for macOS

```bash
cd webhook
blood pkg fetch
BLOOD_CC=/usr/bin/clang blood build webhook.main --target macos-arm64 -o webhook-macos-arm64   # or macos-x64
blood test
```

Blood refuses to compile the package's C with a Clang whose own headers are reached through a symbolic link, as in Nix's wrapper. Xcode's Clang works, with `DEVELOPER_DIR` and `SDKROOT` unset.

## Building for musl

Blood's `crypto.awslc` names no archive for musl, so Blood 0.0.28 stops with:

```
package 'crypto.awslc' declares no prebuilt native archive for target 'linux-x64-musl'
```

The published glibc archive does not serve instead. It needs glibc's checked functions, such as `__memcpy_chk`, which musl lacks.

[`musl`](musl) builds the archive from the publisher's own [build script](https://github.com/anomalyco/awslc) with six lines changed. It takes the startup files that musl alone lacks from Alpine's GCC package. Everything fetched is pinned by commit or by SHA-256. These commands work on macOS and Linux:

```bash
nixpkgs=github:NixOS/nixpkgs/cdaea047fcab9e534ffff5011e32872ec500665d
nix shell $nixpkgs#{cmake,ninja,go,perl,python3,gnupatch,curl} \
  $nixpkgs#llvmPackages_23.{clang-unwrapped,lld,llvm}

(cd webhook && blood pkg fetch)
musl/fetch.sh /tmp/awslc-fetched                                   # the only step with the network
musl/build.sh x86_64 /tmp/awslc-fetched /tmp/awslc-built           # about 75 seconds
musl/webhook.sh x86_64 /tmp/awslc-fetched /tmp/awslc-built         # a few seconds
/tmp/awslc-built/webhook-linux-x64-musl prove
```

Put `aarch64` in place of `x86_64` for arm64, whose program is `webhook-linux-arm64-musl`. A right build prints this and exits with 0:

```
ok  GitHub's own example is accepted
ok  a wrong signature is refused
ok  another body is refused
ok  another secret is refused
ok  AWS-LC's comparison tells same from different
ok  many lengths of key and message give Python's digest
```

`musl/virtual-machine.sh` runs a static musl program in QEMU, for a machine that cannot run it directly:

```bash
ACCEL=hvf musl/virtual-machine.sh aarch64 /tmp/awslc-fetched /tmp/awslc-built/webhook-linux-arm64-musl prove
```
