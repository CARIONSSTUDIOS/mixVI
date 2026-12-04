#!/bin/sh
# Archive data stays outside this checkout.
exec python3 - "$0" "$@" <<'PYTHON'
"""Extend an existing DirectStorage SSD cache with slow reads from local logs."""

import argparse
import hashlib
import re
import shutil
import sys
import tempfile
from pathlib import Path


BLOCK = 64 * 1024
INDEX_LIMIT = 1 << 20


def identity(stat):
    return (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns)


def extend(base, source, destination_root, logs):
    index_file = base / 'index.txt'
    if index_file.stat().st_size > INDEX_LIMIT:
        raise ValueError('The base cache index exceeds the runtime limit')
    tag, archive, length, modified, *entries = index_file.read_text(encoding='utf-8').splitlines()
    old_pages = list(map(int, entries))
    if tag != 'VICTORY-DSTORAGE-READ-CACHE-1':
        raise ValueError('Unsupported DirectStorage cache version')
    original = source.stat()
    if (int(length), int(modified)) != (original.st_size, original.st_mtime_ns // 10**9):
        raise ValueError('Original cache and archive identities differ')
    if (not old_pages or old_pages[0] != 0 or sorted(set(old_pages)) != old_pages
            or old_pages[-1] * BLOCK >= original.st_size):
        raise ValueError('Invalid base cache index')
    old_data = base / 'pages.dat'
    if old_data.stat().st_size != len(old_pages) * BLOCK:
        raise ValueError('Base cache data length disagrees with its index')
    with old_data.open('rb') as cached, source.open('rb') as live:
        header_size = min(BLOCK, original.st_size)
        if cached.read(header_size) != live.read(header_size):
            raise ValueError('Source and cache header disagree')

    slow = re.compile(
        rf'dstorage: slow file read path={re.escape(archive)} offset=(\d+) bytes=(\d+) '
        r'read=(\d+) ok=true cached=false elapsed_ms=([\d.]+)', re.IGNORECASE,
    )
    slow_pages = set()
    for log in logs:
        with log.open(errors='replace') as lines:
            for line in lines:
                if match := slow.search(line):
                    offset, size, read = map(int, match.groups()[:3])
                    if size != read or offset + size > original.st_size or not size:
                        continue
                    slow_pages.update(range(offset // BLOCK, (offset + size - 1) // BLOCK + 1))
    new_pages = sorted(slow_pages.difference(old_pages))
    if not new_pages:
        raise ValueError('No additional missed pages in these logs')
    pages = sorted(set(old_pages).union(new_pages))
    index = '\n'.join([tag, archive, length, modified, *map(str, pages)]) + '\n'
    index_bytes = index.encode('utf-8')
    if len(index_bytes) > INDEX_LIMIT:
        raise ValueError('The extended cache index would exceed the runtime limit')
    if shutil.disk_usage(destination_root).free < len(pages) * BLOCK + len(index_bytes):
        raise ValueError('The destination has insufficient space for the extended cache')
    loc = {page: i for i, page in enumerate(old_pages)}
    destination = Path(tempfile.mkdtemp(prefix='dstorage-slow-', dir=destination_root))
    content = destination / 'pages.dat'
    payload_hash = hashlib.sha256()
    try:
        with old_data.open('rb') as cached, source.open('rb') as live, content.open('xb') as output:
            for page in pages:
                if page in loc:
                    cached.seek(loc[page] * BLOCK)
                    data = cached.read(BLOCK)
                    if len(data) != BLOCK:
                        raise OSError('Short read from base cache')
                else:
                    byte = page * BLOCK
                    live.seek(byte)
                    length_to_read = min(BLOCK, original.st_size - byte)
                    data = live.read(length_to_read)
                    if len(data) != length_to_read:
                        raise OSError('Short read from the archive')
                    data = data.ljust(BLOCK, b'\0')
                output.write(data)
                payload_hash.update(data)
        if identity(source.stat()) != identity(original):
            raise ValueError('Archive changed while preparing the cache')
        with content.open('rb') as verify:
            if hashlib.file_digest(verify, 'sha256').digest() != payload_hash.digest():
                raise ValueError('Trial cache verification failed')
        with (destination / 'index.txt').open('xb') as output:
            output.write(index_bytes)
    except BaseException:
        shutil.rmtree(destination)
        raise
    print(destination)
    print(f'Added {len(new_pages)} pages ({len(new_pages) * BLOCK / (1 << 20):.2f} MiB)', file=sys.stderr)


def main():
    script = Path(sys.argv[1]).resolve(strict=True)
    parser = argparse.ArgumentParser(prog=script.name, description=__doc__)
    parser.add_argument('--base', type=Path, required=True, help='Existing cache directory with index.txt and pages.dat')
    parser.add_argument('--archive', type=Path, required=True, help='Original archive file named by the cache index')
    parser.add_argument('--output-parent', type=Path, required=True, help='Directory on the internal SSD outside the repository')
    parser.add_argument('logs', type=Path, nargs='+', help='Logs collected with VICTORY_DSTORAGE_TRACE_READ_MS enabled')
    args = parser.parse_args(sys.argv[2:])
    try:
        output_parent = args.output_parent.resolve(strict=True)
        if output_parent.is_relative_to(script.parents[2]):
            raise ValueError('Store the DirectStorage cache outside this checkout')
        extend(args.base.resolve(strict=True), args.archive.resolve(strict=True), output_parent, args.logs)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')


if __name__ == '__main__':
    main()
PYTHON
