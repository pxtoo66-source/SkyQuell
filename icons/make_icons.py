"""Draws the app icon (gradient sparkle on a dark rounded tile) as icon.png + icon.ico.
Pure standard library, so it runs anywhere: python make_icons.py"""
import struct, zlib, os

HERE = os.path.dirname(os.path.abspath(__file__))
A = (139, 92, 246)   # violet
B = (249, 115, 22)   # orange
TILE = (20, 20, 24)


def star(cx, cy, r, inner):
    pts = []
    for i in range(8):
        import math
        ang = math.pi / 4 * i - math.pi / 2
        rad = r if i % 2 == 0 else r * inner
        pts.append((cx + rad * math.cos(ang), cy + rad * math.sin(ang)))
    return pts


def inside(poly, x, y):
    c = False
    j = len(poly) - 1
    for i in range(len(poly)):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if (yi > y) != (yj > y) and x < (xj - xi) * (y - yi) / (yj - yi) + xi:
            c = not c
        j = i
    return c


def render(size):
    ss = 3
    big = star(0.47, 0.53, 0.36, 0.28)
    small = star(0.76, 0.25, 0.13, 0.32)
    rad = 0.22
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(ss):
                for sx in range(ss):
                    x = (px + (sx + 0.5) / ss) / size
                    y = (py + (sy + 0.5) / ss) / size
                    # rounded square tile
                    dx = max(rad - x, 0, x - (1 - rad))
                    dy = max(rad - y, 0, y - (1 - rad))
                    if dx * dx + dy * dy > rad * rad:
                        continue
                    if inside(big, x, y) or inside(small, x, y):
                        t = min(max((x + y) / 2, 0), 1)
                        col = tuple(int(A[k] + (B[k] - A[k]) * t) for k in range(3))
                    else:
                        col = TILE
                    acc[0] += col[0]; acc[1] += col[1]; acc[2] += col[2]; acc[3] += 255
            n = ss * ss
            a = acc[3] // n
            if a:
                cov = acc[3] / 255
                row += bytes((int(acc[0] / cov), int(acc[1] / cov), int(acc[2] / cov), a))
            else:
                row += b"\0\0\0\0"
        rows.append(bytes(row))
    return rows


def png(size):
    rows = render(size)
    raw = b"".join(b"\0" + r for r in rows)

    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


sizes = [256, 64, 48, 32, 16]
pngs = {s: png(s) for s in sizes}
open(os.path.join(HERE, "icon.png"), "wb").write(pngs[256])
header = struct.pack("<HHH", 0, 1, len(sizes))
offset = 6 + 16 * len(sizes)
entries, blobs = b"", b""
for s in sizes:
    d = pngs[s]
    entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(d), offset + len(blobs))
    blobs += d
open(os.path.join(HERE, "icon.ico"), "wb").write(header + entries + blobs)
print("wrote icon.png and icon.ico")
