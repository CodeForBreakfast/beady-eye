# AWS-LC through Blood

A small program, written for Blood 0.0.28, that tries AWS-LC through Blood's own packages on Apple and musl Linux, each on x86-64 and arm64. `webhook` checks the signature on a GitHub webhook delivery, with HMAC-SHA256 from `crypto.awslc`. The programs that fetch a picture over HTTPS are in [`../images`](../images).

Only the part that needs nothing beyond Blood's standard library is here so far, which reads the signature header. It does not use AWS-LC yet, and nothing has been run on the four targets.

Run `blood check`, `blood test` and `blood lint` in this directory.
