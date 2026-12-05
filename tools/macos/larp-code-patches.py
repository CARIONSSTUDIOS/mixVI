#!/usr/bin/env python3
"""Writes the table VICTORY_CODE_PATCHES reads from a larp source tree.

    python3 -I tools/macos/larp-code-patches.py <larp source folder> <output file>

larp keeps its per-program code fixes in crates/larp-shader/src/emit/by_hash/code.rs
(with the shared word lists of by_hash.rs and by_hash/defrag_scan.rs). Those words
are the title's own code with a few instructions changed, so the table is never part
of this repository: write it outside the checkout (for example under
~/Library/Caches/MIXVI) and point VICTORY_CODE_PATCHES at it. The format is in
crates/victory-shader/src/code_patches.rs.
"""
import re
import sys
from pathlib import Path


def words_of(text):
    """The u32 literals of a Rust slice body, comments removed."""
    body = re.sub(r'//[^\n]*', '', text)
    return [int(w.replace('_', ''), 16) for w in re.findall(r'0x[0-9A-Fa-f_]+', body)]


def slice_after(text, start):
    """The text of the bracketed slice that opens at or after `start`."""
    open_at = text.index('[', start)
    depth = 0
    for i in range(open_at, len(text)):
        if text[i] == '[':
            depth += 1
        elif text[i] == ']':
            depth -= 1
            if depth == 0:
                return text[open_at + 1:i]
    raise ValueError('unclosed slice')


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    root = Path(sys.argv[1]) / 'crates/larp-shader/src/emit'
    code = (root / 'by_hash/code.rs').read_text()
    named = {'DEFRAG_SCAN': words_of(slice_after((root / 'by_hash/defrag_scan.rs').read_text(), 0))}
    for m in re.finditer(r'const (\w+): &\[u32\] = &\[', code):
        named[m.group(1)] = words_of(slice_after(code, m.end() - 1))
    table = code[code.index('\n&[') + 1:]
    out = ['# Written by tools/macos/larp-code-patches.py from ' + str(Path(sys.argv[1]).name),
           '# name length fnv from to words...']
    entries = re.split(r'\n    Code \{', table)
    for n, entry in enumerate(entries[1:]):
        before = entries[n]
        comment = ' '.join(l.strip()[2:].strip() for l in before.split('\n') if l.strip().startswith('//'))
        programs = list(dict.fromkeys(re.findall(r'\b[0-9a-f]{16}\b', comment)))
        field = lambda k: re.search(k + r':\s*([^,\n]+),', entry).group(1).strip()
        length = int(field('len').replace('_', ''), 0)
        fnv = int(field('fnv').replace('_', ''), 16)
        start = int(field('from').replace('_', ''), 16)
        end = int(field('to').replace('_', ''), 16)
        words_field = re.search(r'words:\s*(\w+|&\[)', entry).group(1)
        words = words_of(slice_after(entry, entry.index('words:'))) if words_field == '&[' else named[words_field]
        name = f'larp{n:02d}' + (f'-{programs[-1]}' if programs else '')
        out.append(f'{name} {length} {fnv:x} {start:x} {end:x} ' + ' '.join(f'{w:x}' for w in words))
    Path(sys.argv[2]).write_text('\n'.join(out) + '\n')
    print(f'{len(out) - 2} entries written to {sys.argv[2]}')


if __name__ == '__main__':
    main()
