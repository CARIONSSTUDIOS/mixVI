#!/bin/bash
# N bounded runs alternating the control and the trial, then the batch's own
# noise floor: the spread of the control runs.
#
#   tools/macos/bench/batch.sh [options] -- <game executable> [launcher arguments]
#
# Options
#   --runs N         pairs of runs, A B A B ... (default 2 pairs: control, trial, control, trial)
#   --trial "K=V K=V"  the trial arm's switches (split on whitespace)
#   --control "K=V"  extra switches for the control arm (default none)
#   --seconds S      each run's bound (default 600)
#   --window A:B     the measurement window in each run (default 60:590)
#   --shots S        screenshots every S seconds in every run (default off)
#   --label NAME     the batch id (default batch-<utc>)
#   --metric NAME    the column the arms are compared on (default median_fps)
#   --warmup         0|1: a discarded control run first (default 0)
#
# Every run goes through bench/run.sh, which takes the game lock, scrubs the
# switches and appends its row. The summary is printed at the end and reads the
# rows back from the results table, so it can be reprinted later:
#   python3 tools/macos/bench/summary.py --batch <label>
#
# A difference smaller than the control spread is noise: the summary says so
# instead of naming a winner.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
runs=2
trial=""
control=""
seconds=600
window="60:590"
shots=0
label=""
metric="median_fps"
warmup=0
exe=""
extra=()

while [ $# -gt 0 ]; do
    case "$1" in
        --runs) runs="${2:?}"; shift 2 ;;
        --trial) trial="${2:?}"; shift 2 ;;
        --control) control="${2:?}"; shift 2 ;;
        --seconds) seconds="${2:?}"; shift 2 ;;
        --window) window="${2:?}"; shift 2 ;;
        --shots) shots="${2:?}"; shift 2 ;;
        --label) label="${2:?}"; shift 2 ;;
        --metric) metric="${2:?}"; shift 2 ;;
        --warmup) warmup="${2:?}"; shift 2 ;;
        --help|-h) sed -n '2,26p' "$0" | sed -n 's/^# \{0,1\}//p'; exit 0 ;;
        --) shift; exe="${1:-}"; shift; extra=("$@"); break ;;
        *) echo "batch.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
done
[ -n "$exe" ] || { echo "batch.sh: no game executable; put it after -- (see --help)" >&2; exit 2; }

[ -n "$label" ] || label="batch-$(date -u +%Y%m%d-%H%M%S)"
# One run of one arm: the switches of an arm are `--set` arguments to run.sh, which
# scrubs everything else.
single() {
    local name="$1" arm="$2" switches="$3"
    local supplied=() assignment
    [ "$shots" = 0 ] || supplied=(--shots "$shots")
    set_args=()
    for assignment in $switches; do set_args[${#set_args[@]}]="$assignment"; done
    local switch_args=()
    for assignment in ${set_args[@]+"${set_args[@]}"}; do
        switch_args[${#switch_args[@]}]=--set
        switch_args[${#switch_args[@]}]="$assignment"
    done
    echo "batch.sh: $name ($arm)${switches:+, $switches}" >&2
    "$here/run.sh" --seconds "$seconds" --window "$window" --label "$name" --arm "$arm" \
        --batch "$label" ${supplied[@]+"${supplied[@]}"} ${switch_args[@]+"${switch_args[@]}"} \
        -- "$exe" ${extra[@]+"${extra[@]}"}
    if [ ! -s "${MIXVI_RUNS:-$HOME/mixVI-runs}/$name/header.txt" ]; then
        echo "batch.sh: $name wrote no header; stopping so the batch stays comparable" >&2
        exit 1
    fi
}

[ "$warmup" = 1 ] && single "$label-warmup" warmup "" >/dev/null
for pair in $(seq 1 "$runs"); do
    single "$label-c$pair" control "$control" >/dev/null
    single "$label-t$pair" trial "$trial" >/dev/null
done

echo
python3 "$here/summary.py" --batch "$label" --metric "$metric"
echo
echo "rows: ${MIXVI_REPORTS:-$HOME/mixVI-reports}/results.tsv, runs: ${MIXVI_RUNS:-$HOME/mixVI-runs}/$label-*"
