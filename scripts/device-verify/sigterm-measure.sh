#!/usr/bin/env bash
# nexus-device-sigterm-measure — 稼働中の compositor へ SIGTERM を送り、終了までの時間を計測する
#
#   bash scripts/device-verify/sigterm-measure.sh
#
# compositor は SIGTERM で猶予10秒の watchdog (`setitimer(ITIMER_REAL)`)
# を起動し、block したままでも `_exit(0)` で必ず終了する。正常系は
# graceful 終了するため watchdog は発火しない (保険として存在する)。
#
# 判定:
#   - 10秒未満で終了 → 正常 (graceful 終了)
#   - 10秒前後で終了 → watchdog が発火した (block していた)
#   - 10秒を超えても生存 → 異常
set -uo pipefail

PID="$(pgrep -x nexus-composito | head -1)"
if [ -z "$PID" ]; then
    echo "ERROR: compositor is not running"
    exit 1
fi
echo "compositor pid=$PID exe=$(readlink /proc/$PID/exe)"

start_ms=$(date +%s%3N)
kill -TERM "$PID" 2>/dev/null || true

exited=0
for _ in $(seq 1 300); do
    if [ ! -r "/proc/$PID/stat" ]; then
        exited=1
        break
    fi
    state="$(sed -e 's/^.*) //' "/proc/$PID/stat" 2>/dev/null | cut -d' ' -f1)"
    # 'Z' = 終了済み (親が wait していないので zombie になっているだけ)
    if [ "$state" = "Z" ] || [ -z "$state" ]; then
        exited=1
        break
    fi
    sleep 0.1
done
end_ms=$(date +%s%3N)

elapsed=$((end_ms - start_ms))
if [ "$exited" = "1" ]; then
    echo "RESULT: exited after ${elapsed}ms (${elapsed} ms)"
else
    echo "RESULT: STILL RUNNING after ${elapsed}ms -- watchdog did not fire"
    exit 1
fi
