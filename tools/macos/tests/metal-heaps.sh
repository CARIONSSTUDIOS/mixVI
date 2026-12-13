#!/bin/sh
# Run the bridge's actual allocation decisions without the Metal frameworks.
set -eu
bridge=$(dirname "$0")/../metal-bridge.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
{
    cat <<'C'
#include <assert.h>
#include <stdint.h>
typedef uint64_t u64;
enum { MTLTextureUsageShaderWrite = 2, MTLTextureUsageRenderTarget = 4 };
C
    sed -n '/^static const u64 TEX_FLAG_EXCLUSIVE =/,/^static NSUInteger tex_heap_bytes(void)/p' "$bridge" | sed '$d'
    cat <<'C'
int main(void) {
    const u64 mib = 1ull << 20, gib = 1ull << 30;
    assert(pool_texture(0, 1 | 16, 1));
    assert(pool_texture(TEX_FLAG_LOW_MIP_POOL, 1, 1));
    assert(!pool_texture(TEX_FLAG_EXCLUSIVE, 1, 0));
    assert(!pool_texture(TEX_FLAG_EXCLUSIVE | TEX_FLAG_ALIAS_POOL, 7, 1));
    assert(pool_texture(TEX_FLAG_ALIAS_POOL, 7, 1));
    assert(pool_texture(TEX_FLAG_RT_POOL, 5, 0));
    assert(!pool_texture(TEX_FLAG_RT_POOL, 5, 1));
    assert(!pool_texture(0, 3, 1));
    assert(texture_heap_size(4096, 2*mib, 1) == 2*mib);
    assert(texture_heap_size(2*mib+4096, 2*mib, 0) == 2*mib+4096);
    assert(texture_heap_size(2*mib+4096, 2*mib, 1) == 2*mib+16384);
    assert(buffer_heap_size(16*gib, mib, 0) == 64*mib);
    assert(buffer_heap_size(16*gib, mib, 1) == 8*mib);
    assert(buffer_heap_size(18*gib, 24*mib, 1) == 24*mib);
    assert(buffer_heap_size(24*gib, mib, 1) == 64*mib);
    assert(buffer_heap_size(32*gib, mib, 1) == 256*mib);
    assert(buffer_heap_size(0, mib, 1) == 256*mib);
}
C
} > "$work/test.c"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror "$work/test.c" -o "$work/test"
"$work/test"
