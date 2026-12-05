"""Draws Hitchhiker's application icon: a white play triangle on a red
disc. Standard library only.

    python packaging/make_icon.py

writes assets/hitchhiker.ico (16 to 256 px) and assets/icon-256.png.
"""

import os
import struct
import zlib

RED = (0xE6, 0x21, 0x17)
WHITE = (0xFF, 0xFF, 0xFF)
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SUPERSAMPLE = 4


def inside_disc(x, y, radius):
    return (x - 0.5) ** 2 + (y - 0.5) ** 2 <= radius ** 2


def inside_triangle(x, y, a, b, c):
    def side(p, q, r):
        return (p[0] - r[0]) * (q[1] - r[1]) - (q[0] - r[0]) * (p[1] - r[1])

    d1, d2, d3 = side((x, y), a, b), side((x, y), b, c), side((x, y), c, a)
    negative = d1 < 0 or d2 < 0 or d3 < 0
    positive = d1 > 0 or d2 > 0 or d3 > 0
    return not (negative and positive)


def draw(size):
    """RGBA rows, top to bottom, in a unit square scaled to `size`."""
    radius = 0.47
    # Nudged right of centre, where a play triangle looks centred.
    tri = ((0.39, 0.29), (0.39, 0.71), (0.74, 0.50))
    rows = []
    n = SUPERSAMPLE
    for py in range(size):
        row = bytearray()
        for px in range(size):
            red = white = 0
            for sy in range(n):
                for sx in range(n):
                    x = (px + (sx + 0.5) / n) / size
                    y = (py + (sy + 0.5) / n) / size
                    if inside_disc(x, y, radius):
                        if inside_triangle(x, y, *tri):
                            white += 1
                        else:
                            red += 1
            covered = red + white
            if covered == 0:
                row += bytes(4)
                continue
            colour = [
                (RED[i] * red + WHITE[i] * white) // covered for i in range(3)
            ]
            row += bytes(colour + [255 * covered // (n * n)])
        rows.append(bytes(row))
    return rows


def png(size, rows):
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    """An .ico holding PNG images, which Windows reads since Vista."""
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in images:
        dim = 0 if size >= 256 else size
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(data for _, data in images)


def main():
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets")
    os.makedirs(root, exist_ok=True)
    images = [(size, png(size, draw(size))) for size in SIZES]
    with open(os.path.join(root, "hitchhiker.ico"), "wb") as f:
        f.write(ico(images))
    with open(os.path.join(root, "icon-256.png"), "wb") as f:
        f.write(images[-1][1])
    print("wrote", os.path.normpath(root))


if __name__ == "__main__":
    main()
