#!/usr/bin/env python3
"""Writes the table of the title's streaming pager from a larp source tree.

    python3 -I tools/macos/larp-pager-table.py <larp source folder> <output .rs file>

larp keeps the pager's entry points (offsets and first instructions) and the
globals its allocator uses in crates/larp-game/src/hooks.rs (`stream_pager`). The
instructions are the title's own bytes, so the table is never part of this
repository: write it outside the checkout (for example
~/Library/Caches/mixVI/larp/pager-table.rs) and build with VICTORY_LARP_PAGER_TABLE
naming it (crates/victory-game/build.rs).
"""
import sys
from pathlib import Path


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    src = (Path(sys.argv[1]) / 'crates/larp-game/src/hooks.rs').read_text()
    start = src.index('stream_pager: Some(StreamPager {') + len('stream_pager: Some(')
    end = src.index('\n    }),', start) + len('\n    }')
    body = src[start:end]
    Path(sys.argv[2]).write_text('// Written by tools/macos/larp-pager-table.py; not part of the repository.\n' + body + '\n')
    print(f'table written to {sys.argv[2]}')


if __name__ == '__main__':
    main()
