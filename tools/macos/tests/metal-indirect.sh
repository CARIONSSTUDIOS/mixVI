#!/bin/sh
# Execute the scalar draw branch of the embedded clamp shader as C++.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
{
    cat <<'CPP'
#include <algorithm>
#include <cassert>
#include <cstdint>
using uint = uint32_t;
using std::min;
using std::max;
#define device
CPP
    sed -n '/^    "static uint clamped(/,/^    "    uint3 g =/ { /uint3 g =/d; s/^    "//; s/\\n"$//; p; }' "$(dirname "$0")/../metal-bridge.sh"
    cat <<'CPP'
    (void)widest;
    return 0;
}
int main() {
    for (uint kind : {1u, 5u}) {
        uint args[5] = {3, 2, 1, 0, 7};
        uint d[8] = {};
        assert(clamped(args, d, kind, 0, 3, 5) == 6);
        assert(d[2] == 1 && d[4] == 7);
        if (kind == 5) assert(d[5] == 1 && d[6] == 2 && d[7] == 1);
        for (uint first : {2u, 4u, UINT32_MAX}) {
            args[2] = first;
            assert(clamped(args, d, kind, 0, 3, 0) == 6);
            assert(clamped(args, d, kind, 0, 3, 5) == 0);
            for (uint i = 0; i < (kind == 5 ? 8u : 5u); ++i) assert(d[i] == 0);
        }
        args[0] = UINT32_MAX;
        args[2] = 0;
        assert(clamped(args, d, kind, 0, 3, 5) == 0);
        args[0] = 3;
        assert(clamped(args, d, kind, 0, 3, 1) == 0);
        assert(clamped(args, d, 0, 0, 3, 1) == 6);
    }
}
CPP
} > "$work/test.cpp"
"${CXX:-c++}" -std=c++17 -Wall -Wextra -Werror "$work/test.cpp" -o "$work/test"
"$work/test"
