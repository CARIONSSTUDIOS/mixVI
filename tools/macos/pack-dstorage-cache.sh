#!/bin/sh
# Build an SSD cache from completed reads in one or more diagnostics logs.
set -eu
if [ "$#" -lt 3 ]; then
    echo "Usage: $0 <archive> <title path> <game.log> [game.log ...]" >&2
    exit 2
fi

exec python3 - "$@" <<'PY'
import hashlib
import re
import shutil
import sys
import tempfile
from itertools import groupby
from pathlib import Path

archive = Path(sys.argv[1])
title_path = sys.argv[2]
block_size = 64 * 1024
initial = archive.stat()
request = re.compile(
    rf'completed archive read path={re.escape(title_path)} offset=(\d+) bytes=(\d+)',
    re.IGNORECASE,
)
pages = {0}
requests = 0
for trace in map(Path, sys.argv[3:]):
    with trace.open(errors='replace') as log:
        for line in log:
            match = request.search(line)
            if not match:
                continue
            offset, length = map(int, match.groups())
            if not length:
                continue
            if offset + length > initial.st_size:
                raise SystemExit('A recorded read exceeds the archive size.')
            pages.update(range(offset // block_size, (offset + length - 1) // block_size + 1))
            requests += 1
if not requests:
    raise SystemExit('The logs contain no completed reads for that title path.')

ordered = sorted(pages)
size = block_size * len(ordered)
index = '\n'.join((
    'VICTORY-DSTORAGE-READ-CACHE-1', title_path, str(initial.st_size),
    str(initial.st_mtime_ns // 1_000_000_000), *map(str, ordered), '',
)).encode()
if len(index) > 1 << 20:
    raise SystemExit('The read index exceeds the runtime limit.')

root = Path.home() / 'Library/Caches/mixVI/storage-trials'
root.mkdir(parents=True, exist_ok=True)
if shutil.disk_usage(root).free < size:
    raise SystemExit('The internal SSD lacks space for the copied blocks.')
print(f'{requests} reads, {len(ordered)} pages, {size} bytes', file=sys.stderr, flush=True)

destination = Path(tempfile.mkdtemp(prefix='archive-pages-', dir=root))
blob = destination / 'pages.dat'
digest = hashlib.sha256()
try:
    with archive.open('rb') as original, blob.open('xb') as packed:
        for _, group in groupby(enumerate(ordered), key=lambda pair: pair[1] - pair[0]):
            _, first = next(group)
            remaining = (1 + sum(1 for _ in group)) * block_size
            original.seek(first * block_size)
            while remaining:
                length = min(remaining, 4 << 20)
                expected = min(length, initial.st_size - original.tell())
                data = original.read(expected)
                if len(data) != expected:
                    raise OSError('Short read from the source archive.')
                data = data.ljust(length, b'\0')
                packed.write(data)
                digest.update(data)
                remaining -= length
    final = archive.stat()
    if (initial.st_ino, initial.st_dev, initial.st_size, initial.st_mtime_ns) != (
        final.st_ino, final.st_dev, final.st_size, final.st_mtime_ns,
    ):
        raise OSError('The archive changed while copying.')
    with blob.open('rb') as verify:
        copied = hashlib.sha256()
        for chunk in iter(lambda: verify.read(4 << 20), b''):
            copied.update(chunk)
    if copied.digest() != digest.digest():
        raise OSError('SSD cache verification failed.')
    (destination / 'index.txt').write_bytes(index)
except (OSError, KeyboardInterrupt):
    shutil.rmtree(destination)
    raise
print(destination)
PY
