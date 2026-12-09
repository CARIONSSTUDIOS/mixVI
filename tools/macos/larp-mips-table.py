#!/usr/bin/env python3
"""Writes the table of mip streaming's functions from a larp source tree.

    python3 -I tools/macos/larp-mips-table.py <larp source folder> <output .rs file>

larp keeps, per game build, the offsets and first instructions of the texture
functions its streamed-texture layer replaces (crates/larp-game/src/mips.rs,
`MIPS`). Those instructions are the title's own bytes, so the table is never part
of this repository: write it outside the checkout (for example
~/Library/Caches/mixVI/larp/mips-table.rs) and build with
VICTORY_LARP_MIPS_TABLE naming it (crates/victory-game/build.rs). Without it the
table is empty and VICTORY_LARP_MIPS reports that it is not usable.
"""
import sys
from pathlib import Path


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    src = (Path(sys.argv[1]) / 'crates/larp-game/src/mips.rs').read_text()
    start = src.index('const MIPS: &[Mips] = ')
    body = src[start + len('const MIPS: &[Mips] = '):]
    end = body.index('\n}];') + len('\n}]')
    Path(sys.argv[2]).write_text('// Written by tools/macos/larp-mips-table.py; not part of the repository.\n'
                                 + body[:end] + '\n')
    print(f'table written to {sys.argv[2]}')


if __name__ == '__main__':
    main()
