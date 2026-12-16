#!/usr/bin/env bash
# nexus-device-notification-zone-check — 実機で通知ゾーン表示を客観検証する [obsolete]
#
#   bash scripts/device-verify/notification-zone-check.sh
#
# 2026-12-16: コアの通知ゾーン表示と /api/notification-zone、通知の
# configure キーは削除された。通知の表示は将来、外部 notifier と汎用の
# overlay / layer 能力で構成する。旧検証は実行できないため、
# 互換のため SKIP として正常終了する。
set -uo pipefail

echo "SKIP: notification-zone-check.sh is obsolete (core notification API removed 2026-12-16)"
echo "SKIP: notification display must be verified with an external notifier and overlay/layer"
exit 0
