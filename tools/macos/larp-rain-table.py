#!/usr/bin/env python3
"""Writes the table of larp's rain height-range fix from a larp source tree.

    python3 -I tools/macos/larp-rain-table.py <larp source folder> <output .rs file>

larp keeps where the rain collision phase's prepare is (offset and first
instructions), the height map build's two calls of the phase's getter and
where the phase holds its height range in crates/larp-game/src/hooks.rs
(`rain_height_range`). The instructions are the title's own bytes, so the
table is never part of this repository: write it outside the checkout (for
example ~/Library/Caches/MIXVI/larp/rain-table.rs) and build with
VICTORY_LARP_RAIN_TABLE naming it (crates/victory-game/build.rs).
"""
import sys
from pathlib import Path


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    src = (Path(sys.argv[1]) / 'crates/larp-game/src/hooks.rs').read_text()
    start = src.index('rain_height_range: Some(RainHeightRange {') + len('rain_height_range: Some(')
    end = src.index('\n    }),', start) + len('\n    }')
    body = src[start:end]
    Path(sys.argv[2]).write_text('// Written by tools/macos/larp-rain-table.py; not part of the repository.\n' + body + '\n')
    print(f'table written to {sys.argv[2]}')


if __name__ == '__main__':
    main()
