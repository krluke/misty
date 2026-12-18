#!/usr/bin/env bash
# misty-device-notification-check — 実機で通知 / OSD (E-5) を客観検証する [obsolete]
#
#   bash scripts/device-verify/notification-check.sh
#
# 2026-12-16: コアの通知モジュールと通知 API (/api/notify, /api/notifications,
# /api/notify/dismiss) は削除された。通知の表示は将来、外部 notifier と
# 汎用の overlay / layer 能力で構成する。旧検証は実行できないため、
# 互換のため SKIP として正常終了する。
set -uo pipefail

echo "SKIP: notification-check.sh is obsolete (core notification API removed 2026-12-16)"
echo "SKIP: notification display must be verified with an external notifier and overlay/layer"
exit 0
