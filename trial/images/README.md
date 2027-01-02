# Fetching a picture over HTTPS

Two small programs, written for Blood 0.0.28, that fetch a PNG over TLS 1.3, directly or through a proxy. Both keep the limits `bdi` has today: 8 MiB, ten seconds, ten redirects, and no address that names a user.

- **`picture_curl` runs `curl`,** which brings its own TLS and proxy support.
- **`picture_awslc` uses Blood's HTTP client** with TLS from AWS-LC through `tls.awslc`. Blood's client has no proxy support, so the program asks the proxy for a tunnel itself and hands the open connection over.

`picture` holds what the two share: the limits, which addresses may be fetched, and which proxy the environment names.

## Results

[`rig/rig.py`](rig/rig.py) runs a program against 52 cases, with every server and proxy on loopback. It checks that each picture arrives, and that each refusal is for the right reason.

| Target | `picture_curl` | `picture_awslc` | Run on |
|---|---|---|---|
| macOS arm64 | 52 of 52 | 52 of 52 | A real processor |
| macOS x86-64 | Only built | Only built | |
| musl arm64 | 52 of 52 | 52 of 52 | A real processor, in a virtual machine |
| musl x86-64 | 52 of 52 | 52 of 52 | A real processor |

Each program refused a certificate that had expired, one not yet valid, one for another host, one from an unknown authority and one that signs itself. Through a proxy, it refused the expired one, the one for another host and the one from an unknown authority. It also refused a server with nothing newer than TLS 1.2.

`picture_awslc` refuses a proxy reached over HTTPS, and three of its 52 cases check that it does. `picture_curl` uses such a proxy.

| Size in bytes | `picture_curl` | `picture_awslc` |
|---|---|---|
| macOS arm64 | 652,972 | 3,306,925 |
| macOS x86-64 | 665,136 | 4,335,360 |
| musl arm64 | 665,992 | 3,422,256 |
| musl x86-64 | 692,856 | 4,373,488 |

## What the trial found

- **macOS's own `curl` cannot be told to insist on TLS 1.3.** It speaks TLS 1.3, but stops with status 4 when given `--tlsv1.3`. Offering it only the ciphers that TLS 1.3 has gets the same result. Other builds of `curl` may refuse those names in that list, so `picture_curl` tries the usual option first.
- **`curl` checks a proxy's certificate against its own list of authorities,** even where `SSL_CERT_FILE` names another. `picture_curl` passes the named file on with `--proxy-cacert`.
- **`curl` shows the picture's address to other users of the machine,** in the list of processes.
- **Blood targets macOS 14.4 at the oldest.** It does so only with `MACOSX_DEPLOYMENT_TARGET=14.4`. Without that, or with anything older, it targets 15.0 and says nothing. AWS-LC's archives need 14.4 too.
- **Both programs trust the system's certificate authorities.** On musl they were also run with the test authority in `/etc/ssl/certs/ca-certificates.crt` and named nowhere else. With no authorities installed, `picture_awslc` refuses every picture over HTTPS unless `SSL_CERT_FILE` names a list.

## Running it

The rig needs Python, and certificates made with OpenSSL 3.4 or later:

```bash
mkdir /tmp/certificates && rig/certificates.sh /tmp/certificates
```

On macOS, build with Xcode's Clang, with `DEVELOPER_DIR` and `SDKROOT` unset:

```bash
BLOOD_CC=/usr/bin/clang blood build picture_awslc.main -o build/picture_awslc
python3 rig/rig.py --certificates /tmp/certificates --sandbox --no-https-proxies build/picture_awslc
```

For musl, make the sysroot and the AWS-LC archive as [`../awslc`](../awslc/README.md#building-for-musl) says, in the shell it gives. `BLOOD_CC` names a Clang that links with LLD:

```bash
blood pkg fetch
rig/musl.sh x86_64 /tmp/awslc-fetched/sysroot-x86_64 /tmp/awslc-built/awslc-5.19.0-1-linux-x64-musl.tar.gz
python3 rig/rig.py --certificates /tmp/certificates build/picture_curl-x86_64-linux-musl
python3 rig/rig.py --certificates /tmp/certificates --no-https-proxies build/picture_awslc-x86_64-linux-musl
```

`picture_curl` needs `curl` on `PATH`. Each run ends with these lines and exits with 0:

```
52 of 52 as they must be
the host in NO_PROXY did not go through the proxy
the unknown authority was reached through the proxy
```

On a Mac with Apple silicon, `rig/linux.sh` does the same in a virtual machine with no network:

```bash
rig/linux.sh aarch64 /tmp/certificates build/picture_awslc-aarch64-linux-musl --no-https-proxies
```
