#!/bin/sh
# Adapted from macbox-gdk PR #169. Exercise the bridge function with concurrent callers.
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
bridge=${1:-"$root/tools/macos/metal-bridge.sh"}
work=$(mktemp -d "${TMPDIR:-/tmp}/mix-metal-clock.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

{
    cat <<'C'
#include <dispatch/dispatch.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>

typedef uint64_t u64;
typedef struct { uint32_t numer, denom; } mach_timebase_info_data_t;
static _Atomic unsigned calls;

static int mach_timebase_info(mach_timebase_info_data_t *base)
{
    atomic_fetch_add(&calls, 1);
    base->numer = 125;
    for (int pass = 0; pass < 100; pass++) sched_yield();
    base->denom = 3;
    return 0;
}

static u64 mach_absolute_time(void) { return 1000; }
C
    awk '/^static u64 now_ns\(void\)$/{body=1} body{print} body && /^}$/{exit}' "$bridge"
    cat <<'C'
static _Atomic unsigned ready, bad;

static void *read_clock(void *unused)
{
    (void)unused;
    atomic_fetch_add(&ready, 1);
    while (atomic_load(&ready) != 8) sched_yield();
    for (unsigned i = 0; i < 1000; i++) {
        if (now_ns() != 41666) atomic_fetch_add(&bad, 1);
    }
    return NULL;
}

int main(void)
{
    pthread_t threads[8];
    for (unsigned i = 0; i < 8; i++) if (pthread_create(&threads[i], NULL, read_clock, NULL)) return 2;
    for (unsigned i = 0; i < 8; i++) if (pthread_join(threads[i], NULL)) return 3;
    printf("Metal clock initializations: %u, incorrect times: %u\n", atomic_load(&calls), atomic_load(&bad));
    return atomic_load(&calls) != 1 || atomic_load(&bad) != 0;
}
C
} > "$work/test.c"
/usr/bin/clang -arch x86_64 -std=c11 -O1 -fblocks -pthread -Wall -Wextra -Werror "$work/test.c" -o "$work/test"
"$work/test"
