#!/bin/sh
# Tests frame generation's whole-frame confidence rule.
#
# The rule lives inside metal-bridge.sh's embedded Objective-C, so the Rust test suite cannot
# reach it and the bridge build only proves it compiles. This extracts the function exactly as
# the bridge ships it - no mirror to drift - and links it against the cases that decide whether a
# generated frame is shown at all.
#
#   tools/macos/framegen-rule-test.sh
set -e
bridge="$(cd "$(dirname "$0")" && pwd)/metal-bridge.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

{
    echo '#include <stdio.h>'
    echo '#include <stdint.h>'
    echo 'typedef uint64_t u64;'
    sed -n '/^#define FG_BAD_SHARE_PCT/,/^}$/p' "$bridge"
    cat <<'CASES'

static int failures;
static void expect(int want, u64 sad_bad, u64 edge, u64 total, const char *what)
{
    int got = fg_frame_is_repeat(sad_bad, edge, total);
    if (got != want) {
        printf("FAIL %s: %llu bad, %llu edge of %llu -> repeat %d, wanted %d\n",
               what, (unsigned long long)sad_bad, (unsigned long long)edge,
               (unsigned long long)total, got, want);
        failures++;
    } else {
        printf("ok   %s\n", what);
    }
}

int main(void)
{
    expect(1, 0, 0, 0, "nothing measured repeats rather than inventing a frame");
    expect(0, 0, 0, 1000, "a matched field is interpolated");
    expect(0, 349, 499, 1000, "just under both shares is interpolated");
    expect(1, 350, 0, 1000, "35% unmatched repeats");
    expect(1, 0, 500, 1000, "half the blocks on the search edge repeats");
    expect(1, 900, 900, 1000, "a camera turn repeats");
    expect(0, 1, 1, 4, "a tiny grid with one bad block stays under the share");
    expect(1, 4, 0, 4, "a tiny grid where every block is bad repeats");
    if (failures) {
        printf("%d case(s) failed\n", failures);
        return 1;
    }
    printf("the frame generation confidence rule holds\n");
    return 0;
}
CASES
} > "$tmp/rule.c"

clang -Wall -Werror -o "$tmp/rule" "$tmp/rule.c"
"$tmp/rule"
