#!/usr/bin/env python3
"""Generate the mip, pager and rain hook tables from a supported local PE image."""

import hashlib
import mmap
import os
from pathlib import Path
import re
import struct
import sys
import tempfile


SERIES_1021_SHA256 = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993"
ENTRY = re.compile(r"@(?P<rva>0x[0-9A-F_]+):(?P<size>\d+)@")


def executable_sections(image):
    pe = struct.unpack_from("<I", image, 0x3C)[0]
    if image[:2] != b"MZ" or image[pe:pe + 4] != b"PE\0\0":
        raise ValueError("expected a PE executable")
    section_count = struct.unpack_from("<H", image, pe + 6)[0]
    optional_size = struct.unpack_from("<H", image, pe + 20)[0]
    section_start = pe + 24 + optional_size
    for index in range(section_count):
        header = section_start + index * 40
        virtual_size, rva, raw_size, offset = struct.unpack_from("<IIII", image, header + 8)
        flags = struct.unpack_from("<I", image, header + 36)[0]
        if flags & 0x20000000:
            yield rva, min(virtual_size, raw_size), offset


def render(template, image, sections):
    def substitute(match):
        rva = int(match["rva"], 16)
        size = int(match["size"])
        for start, length, offset in sections:
            if start <= rva and rva + size <= start + length:
                file_offset = offset + rva - start
                if file_offset + size <= len(image):
                    return ", ".join(f"0x{byte:02X}" for byte in image[file_offset:file_offset + size])
        raise ValueError(f"hook at RVA {rva:#x} is outside file-backed executable code")

    return ENTRY.sub(substitute, template)


def write_if_changed(path, text):
    if path.is_file() and path.read_text() == text:
        return
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as output:
        staging = Path(output.name)
        try:
            output.write(text)
            output.close()
            os.replace(staging, path)
        finally:
            staging.unlink(missing_ok=True)


def main():
    if len(sys.argv) != 3:
        sys.exit(f"usage: {sys.argv[0]} GAME.exe OUTPUT_DIRECTORY")
    executable, output = map(Path, sys.argv[1:])
    try:
        with executable.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as image:
            if hashlib.sha256(image).hexdigest() != SERIES_1021_SHA256:
                sys.exit("larp tables: no generation recipe for this executable")
            sections = list(executable_sections(image))
            tables = {}
            for name in ("mips", "pager", "rain"):
                template = Path(__file__).with_name(f"larp-{name}-series-1.0.2.1.txt").read_text()
                tables[name] = render(template, image, sections)
        output.mkdir(mode=0o700, parents=True, exist_ok=True)
        for name, table in tables.items():
            write_if_changed(output / f"{name}-table.rs", table)
    except (OSError, ValueError, struct.error) as error:
        sys.exit(f"larp tables: {error}")


if __name__ == "__main__":
    main()
