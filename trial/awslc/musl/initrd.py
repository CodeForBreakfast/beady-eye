"""Packs one static program as the whole of a Linux system: initrd.py <program> <initrd>"""
import itertools
import stat
import sys

inodes = itertools.count(1)


def padded(data):
    return data + bytes(-len(data) % 4)


def entry(name, mode, data=b"", device=(0, 0)):
    path = name.encode() + b"\0"
    fields = (next(inodes), mode, 0, 0, 1, 0, len(data), 0, 0, *device, len(path), 0)
    header = b"070701" + b"".join(b"%08x" % field for field in fields)
    return padded(header + path) + padded(data)


program, initrd = sys.argv[1:]
with open(program, "rb") as file:
    contents = file.read()
with open(initrd, "wb") as file:
    file.write(entry("dev", stat.S_IFDIR | 0o755))
    file.write(entry("dev/console", stat.S_IFCHR | 0o600, device=(5, 1)))
    file.write(entry("init", stat.S_IFREG | 0o755, contents))
    file.write(entry("TRAILER!!!", 0))
