#!/usr/bin/env bash
# Makes the test certificates in the directory given. Needs OpenSSL 3.4 or later.
set -euo pipefail
cd "$1"

key() { openssl ecparam -name prime256v1 -genkey -noout -out "$1.key"; }

authority() {
  key "$1"
  openssl req -x509 -new -key "$1.key" -subj "/CN=$1" -days 3650 -out "$1.pem" \
    -addext 'basicConstraints=critical,CA:TRUE' -addext 'keyUsage=critical,keyCertSign,cRLSign'
}

# leaf <name> <authority> <subject alternative names> <not before> <not after>
leaf() {
  key "$1"
  openssl req -new -key "$1.key" -subj "/CN=$1" -out "$1.csr"
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' "$3" >"$1.ext"
  openssl x509 -req -in "$1.csr" -CA "$2.pem" -CAkey "$2.key" -extfile "$1.ext" \
    -not_before "$4" -not_after "$5" -out "$1.pem" 2>/dev/null
  rm "$1.csr" "$1.ext"
}

names='DNS:picture.test,DNS:expired.test,DNS:localhost,IP:127.0.0.1'
authority trusted
authority stranger
leaf good trusted "$names" 20260101000000Z 20350101000000Z
leaf expired trusted "$names" 20250101000000Z 20260101000000Z
leaf early trusted "$names" 20340101000000Z 20350101000000Z
leaf elsewhere trusted 'DNS:elsewhere.test,IP:192.0.2.1' 20260101000000Z 20350101000000Z
leaf unknown stranger "$names" 20260101000000Z 20350101000000Z
key itself
openssl req -x509 -new -key itself.key -subj '/CN=itself' -days 3650 -out itself.pem -addext "subjectAltName=$names"
