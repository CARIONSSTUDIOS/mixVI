#!/bin/sh
# Exercise the indicator without a window, title data, or a GPU workload.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
bridge="$root/tools/macos/metal-bridge.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/mix-compile-hud.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

{
    cat <<'C'
#include <assert.h>
#include <dispatch/dispatch.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
typedef uint64_t u64;
C
    sed -n '/^enum compile_status /,/^static NSString \*const PRESENT_SOURCE /p' "$bridge" | sed '$d'
    cat <<'C'
static void short_compile(void)
{
    bool tracked __attribute__((cleanup(end_compile))) = begin_compile();
    assert(tracked);
}

int main(void)
{
    if (!compile_hud_enabled()) {
        assert(!begin_compile() && compile_status_at(0) == COMPILE_HIDDEN);
        return 0;
    }
    assert(compile_status_at(0) == COMPILE_IDLE);
    bool first = begin_compile();
    bool second = begin_compile();
    assert(first && second && compile_status_at(100) == COMPILE_ACTIVE);
    end_compile(&first);
    assert(compile_status_at(200) == COMPILE_ACTIVE);
    end_compile(&second);
    assert(compile_status_at(1000) == COMPILE_RECENT);
    assert(compile_status_at(750000999) == COMPILE_RECENT);
    assert(compile_status_at(750001000) == COMPILE_IDLE);
    short_compile();
    assert(compile_status_at(1000000000) == COMPILE_RECENT);
    return 0;
}
C
} > "$work/test.c"
/usr/bin/clang -arch x86_64 -std=c11 -O1 -fblocks -Wall -Wextra -Werror "$work/test.c" -o "$work/test"
MIX_METAL_COMPILE_HUD=0 "$work/test"
MIX_METAL_COMPILE_HUD=1 "$work/test"
echo 'Metal compile HUD states passed'
