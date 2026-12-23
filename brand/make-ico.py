#!/usr/bin/env python3
"""Builds brand/agorpa/agorpa.ico from the PNGs in brand/agorpa/ (standard library only).

The PNG bytes are stored as they are (PNG-compressed ICO, Windows Vista and later), so the
output is the same on every run. Run it again after changing a PNG and commit the result.
Usage: python3 brand/make-ico.py   (self-checks the file it wrote)
"""
import pathlib
import struct

SIZES = (16, 24, 32, 48, 64, 128, 256)
DIR = pathlib.Path(__file__).resolve().parent / "agorpa"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def build() -> bytes:
    images = []
    for size in SIZES:
        data = (DIR / f"agorpa-icon-{size}.png").read_bytes()
        width, height = struct.unpack(">II", data[16:24])
        assert data.startswith(PNG_SIGNATURE), f"{size}: not a PNG"
        assert (width, height) == (size, size), f"{size}: PNG is {width}x{height}"
        images.append(data)
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in zip(SIZES, images):
        # A width or height of 256 is written as 0.
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(images)


def check(ico: bytes) -> None:
    reserved, kind, count = struct.unpack("<HHH", ico[:6])
    assert (reserved, kind, count) == (0, 1, len(SIZES))
    for i, size in enumerate(SIZES):
        w, h, _, _, _, _, length, offset = struct.unpack("<BBBBHHII", ico[6 + 16 * i : 22 + 16 * i])
        assert (w or 256, h or 256) == (size, size)
        assert ico[offset : offset + 8] == PNG_SIGNATURE and offset + length <= len(ico)


if __name__ == "__main__":
    ico = build()
    check(ico)
    (DIR / "agorpa.ico").write_bytes(ico)
    print(f"wrote {DIR / 'agorpa.ico'} ({len(ico)} bytes, sizes {SIZES})")
