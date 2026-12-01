#!/bin/sh
# macOS GPU wire-limit, AGX memory pressure, and App Nap health checker (AGE-7).
#
# Usage:
#   tools/macos/macos-health.sh [--last 15m | --start 'YYYY-MM-DD HH:MM:SS'] [--no-log] [--strict]
#   tools/macos/macos-health.sh watch [--strict] -- <command...>
#
# Checks:
#   1. hw.memsize vs vm.global_user_wire_limit (flags < 64 GiB on >= 48 GiB Macs).
#   2. AGXAccelerator "Alloc system memory" - "In use system memory" delta (> 1.5 GiB warns).
#   3. Kernel IOGPU "FAILED To Free" eviction count over the window (non-zero warns).
#   4. runningboardd App Nap "cpu:Y" throttles on Wine over the window (non-zero warns).
set -e

usage() {
    cat >&2 <<'EOF'
Usage:
  tools/macos/macos-health.sh [--last 15m | --start 'YYYY-MM-DD HH:MM:SS'] [--no-log] [--strict]
  tools/macos/macos-health.sh watch [--strict] -- <command...>
EOF
    exit 2
}

run_check() {
    window_mode="$1"
    window_val="$2"
    no_log="$3"
    strict="$4"

    mem=$(sysctl -n hw.memsize 2>/dev/null || echo 0)
    wire=$(sysctl -n vm.global_user_wire_limit 2>/dev/null || echo 0)
    user_wire=$(sysctl -n vm.user_wire_limit 2>/dev/null || echo 0)
    global_appnap=$(defaults read -g NSAppSleepDisabled 2>/dev/null || echo "unset")

    agx_raw=$(/usr/sbin/ioreg -r -c AGXAccelerator 2>/dev/null || true)
    agx_alloc=$(printf '%s\n' "$agx_raw" | sed -n 's/.*"Alloc system memory"=\([0-9]*\).*/\1/p' | head -n 1)
    agx_inuse=$(printf '%s\n' "$agx_raw" | sed -n 's/.*"In use system memory"=\([0-9]*\).*/\1/p' | head -n 1)
    agx_alloc="${agx_alloc:-0}"
    agx_inuse="${agx_inuse:-0}"

    evictions="-1"
    appnap_hits="-1"
    if [ "$no_log" -eq 0 ]; then
        if [ "$window_mode" = "start" ]; then
            evictions=$(/usr/bin/log show --start "$window_val" \
                --predicate 'process == "kernel" AND senderImagePath CONTAINS "IOGPU" AND eventMessage CONTAINS "FAILED To Free"' \
                --style compact 2>/dev/null | grep -c "FAILED To Free" || true)
            appnap_hits=$(/usr/bin/log show --start "$window_val" \
                --predicate 'process == "runningboardd" AND eventMessage CONTAINS "Set AppNap state" AND eventMessage CONTAINS "wine"' \
                --style compact 2>/dev/null | grep -c "cpu:Y" || true)
        else
            evictions=$(/usr/bin/log show --last "$window_val" \
                --predicate 'process == "kernel" AND senderImagePath CONTAINS "IOGPU" AND eventMessage CONTAINS "FAILED To Free"' \
                --style compact 2>/dev/null | grep -c "FAILED To Free" || true)
            appnap_hits=$(/usr/bin/log show --last "$window_val" \
                --predicate 'process == "runningboardd" AND eventMessage CONTAINS "Set AppNap state" AND eventMessage CONTAINS "wine"' \
                --style compact 2>/dev/null | grep -c "cpu:Y" || true)
        fi
    fi

    python3 - "$mem" "$wire" "$user_wire" "$global_appnap" "$agx_alloc" "$agx_inuse" "$evictions" "$appnap_hits" "$window_mode:$window_val" "$strict" <<'PY'
import sys
mem = int(sys.argv[1])
wire = int(sys.argv[2])
user_wire = int(sys.argv[3])
global_appnap = sys.argv[4].strip()
agx_alloc = int(sys.argv[5])
agx_inuse = int(sys.argv[6])
evictions = int(sys.argv[7])
appnap_hits = int(sys.argv[8])
window = sys.argv[9]
strict = int(sys.argv[10])

GIB = float(1 << 30)
delta = max(0, agx_alloc - agx_inuse)
warnings = []

wire_status = "OK"
if mem >= 51539607552 and wire > 0 and wire < 68719476736:
    wire_status = "WARN"
    warnings.append(f"vm.global_user_wire_limit ({wire/GIB:.1f} GiB) < 64.0 GiB on {mem/GIB:.0f} GiB Mac; see README 'Optional: the wire limit'")

agx_status = "OK"
if delta > int(1.5 * GIB):
    agx_status = "WARN"
    warnings.append(f"AGX unwired delta {delta/GIB:.2f} GiB > 1.50 GiB (possible GPU eviction slow state)")

if evictions > 0:
    warnings.append(f"IOGPU logged {evictions} 'FAILED To Free' eviction(s) in {window}")
if appnap_hits > 0:
    warnings.append(f"runningboardd logged {appnap_hits} Wine App Nap throttle(s) (cpu:Y) in {window}")

print("macos-health:")
print(f"  memory      : RAM={mem/GIB:.1f} GiB  vm.global_user_wire_limit={wire/GIB:.1f} GiB  vm.user_wire_limit={user_wire/GIB:.1f} GiB  [{wire_status}]")
print(f"  AGX memory  : alloc={agx_alloc/GIB:.2f} GiB  in_use={agx_inuse/GIB:.2f} GiB  unwired_delta={delta/GIB:.2f} GiB  [{agx_status}]")
print(f"  App Nap     : global NSAppSleepDisabled={global_appnap} (victory_metal.so suppresses App Nap per-process automatically)")
if evictions >= 0:
    ev_tag = "OK" if evictions == 0 else "WARN"
    an_tag = "OK" if appnap_hits == 0 else "WARN"
    print(f"  unified log : window={window}  IOGPU_FAILED_To_Free={evictions} [{ev_tag}]  wine_AppNap_cpuY={appnap_hits} [{an_tag}]")
else:
    print("  unified log : skipped (--no-log)")

if warnings:
    for w in warnings:
        print(f"  WARNING: {w}", file=sys.stderr)
    if strict:
        sys.exit(1)
else:
    print("  status      : HEALTHY")
PY
}

mode="check"
if [ "${1:-}" = "watch" ]; then
    mode="watch"
    shift
fi

window_mode="last"
window_val="15m"
no_log=0
strict=0

while [ $# -gt 0 ]; do
    case "$1" in
    --last) [ $# -ge 2 ] || usage; window_mode="last"; window_val="$2"; shift 2 ;;
    --start) [ $# -ge 2 ] || usage; window_mode="start"; window_val="$2"; shift 2 ;;
    --no-log) no_log=1; shift ;;
    --strict) strict=1; shift ;;
    --help|-h) usage ;;
    --) shift; break ;;
    *) echo "macos-health.sh: unknown option $1" >&2; usage ;;
    esac
done

if [ "$mode" = "watch" ]; then
    [ $# -ge 1 ] || usage
    start_ts=$(date "+%Y-%m-%d %H:%M:%S")
    rc=0
    "$@" || rc=$?
    echo "" >&2
    run_check "start" "$start_ts" "$no_log" "$strict" || { [ "$rc" -ne 0 ] || rc=$?; }
    exit "$rc"
else
    run_check "$window_mode" "$window_val" "$no_log" "$strict"
fi
