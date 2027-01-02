"""Prints the digest that `digests_of_many_lengths` in proof.blood must give."""
import hashlib
import hmac

digest = bytes(32)
for key_length in range(201):
    for length in (0, 1, 31, 55, 56, 63, 64, 65, 127, 128, 129, 1000):
        key = bytes((key_length * 7 + i) & 255 for i in range(key_length))
        message = digest + bytes((length * 3 + i) & 255 for i in range(length))
        digest = hmac.new(key, message, hashlib.sha256).digest()
print(digest.hex())
