#!/bin/sh
# Convert external native Metal target-probe buffers to RGB PNGs. No packages
# needed; writes previews beside the raw files, which must stay outside Git.
exec python3 - "$@" <<'PY'
import argparse
import math
import pathlib
import re
import struct
import zlib

p = argparse.ArgumentParser(description='Preview external Metal target probe buffers')
p.add_argument('folder', type=pathlib.Path)
p.add_argument('--exposure', type=float, default=1.0)
a = p.parse_args()

def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))

def unsigned_float(v, mantissa):
    e, m = v >> mantissa, v & ((1 << mantissa) - 1)
    if e == 31:
        return float('inf') if not m else float('nan')
    return m * 2 ** (1 - 15 - mantissa) if not e else (1 + m / (1 << mantissa)) * 2 ** (e - 15)

def decoder(fmt):
    if fmt in (70, 71, 80, 81):
        def rgba(data, off):
            r, g, b, _ = struct.unpack_from('4B', data, off)
            return ((b, g, r) if fmt in (80, 81) else (r, g, b))
        return 4, lambda d, o: tuple(v / 255 for v in rgba(d, o))
    if fmt in (90, 91, 92, 93, 53):
        def packed(data, off):
            n = struct.unpack_from('<I', data, off)[0]
            if fmt in (90, 91):
                return tuple(((n >> s) & 1023) / 1023 for s in (0, 10, 20))
            if fmt == 92:
                return unsigned_float(n & 2047, 6), unsigned_float((n >> 11) & 2047, 6), unsigned_float(n >> 22, 5)
            if fmt == 93:
                return tuple(((n >> s) & 511) * 2 ** ((n >> 27) - 24) for s in (0, 9, 18))
            # Integer targets can hold packed material data. Display raw bytes,
            # rather than claiming a color interpretation for those bitfields.
            return tuple(((n >> s) & 255) / 255 for s in (0, 8, 16))
        return 4, packed
    formats = {
        10: ('B', 255), 12: ('b', 127), 13: ('B', 255),
        20: ('H', 65535), 22: ('h', 32767), 23: ('H', 65535), 25: ('e', 1),
        30: ('2B', 255), 32: ('2b', 127), 33: ('2B', 255),
        55: ('f', 1), 60: ('2H', 65535), 62: ('2h', 32767),
        63: ('2H', 65535), 65: ('2e', 1), 72: ('4b', 127),
        73: ('4B', 255), 74: ('4b', 127), 105: ('2f', 1),
        110: ('4H', 65535), 112: ('4h', 32767), 113: ('4H', 65535),
        114: ('4h', 32767), 115: ('4e', 1), 125: ('4f', 1),
    }
    if fmt not in formats:
        return None
    layout, scale = formats[fmt]
    unpack = struct.Struct('<' + layout)
    def decode(data, off):
        v = tuple(x / scale for x in unpack.unpack_from(data, off))
        return v * 3 if len(v) == 1 else (v + (0,))[:3]
    return unpack.size, decode

for path in sorted([*a.folder.glob('pass-*-rt-*.bin'), *a.folder.glob('post-*.bin')]):
    m = re.search(r'-w(\d+)-h(\d+)-f(\d+)-row(\d+)\.bin$', path.name)
    if not m:
        continue
    w, h, fmt, row = map(int, m.groups())
    dec = decoder(fmt)
    if not dec:
        print(f'{path.name}: unsupported preview format {fmt}; raw data preserved')
        continue
    stride, decode = dec
    data = path.read_bytes()
    if len(data) != row * h or w * stride > row:
        raise ValueError(f'{path}: invalid row pitch or data length')
    pixels = bytearray()
    invalid = 0
    for y in range(h):
        pixels.append(0)
        for x in range(w):
            rgb = decode(data, y * row + x * stride)
            for value in rgb:
                if not math.isfinite(value):
                    invalid += 1
                    value = 1.0 if value > 0 else 0.0
                pixels.append(round(max(0.0, min(1.0, value * a.exposure)) * 255))
    png = b'\x89PNG\r\n\x1a\n'
    png += chunk(b'IHDR', struct.pack('>2I5B', w, h, 8, 2, 0, 0, 0))
    png += chunk(b'IDAT', zlib.compress(pixels, 1)) + chunk(b'IEND', b'')
    out = path.with_suffix('.png')
    out.write_bytes(png)
    print(f'{out}: storage_format={fmt}, nonfinite_channels={invalid}, exposure={a.exposure}')
PY
