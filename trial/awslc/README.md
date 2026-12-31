# AWS-LC through Blood

Two small programs, written for Blood 0.0.28, that try AWS-LC through Blood's own packages on Apple and musl Linux, each on x86-64 and arm64.

- `picture` fetches a PNG over HTTPS, with TLS from `tls.awslc`.
- `webhook` checks the signature on a GitHub webhook delivery, with HMAC-SHA256 from `crypto.awslc`.

Only the parts that need nothing beyond Blood's standard library are here so far: the PNG limits and the reading of the signature header. Neither program uses AWS-LC yet, and nothing has been run on the four targets.

Run `blood check`, `blood test` and `blood lint` in this directory.
