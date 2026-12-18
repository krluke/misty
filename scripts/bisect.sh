#!/usr/bin/env bash
# 回帰の最初の broken commit を `git bisect` で特定する補助スクリプト。
#
# 使い方:
#   scripts/bisect.sh --cmd 'nix develop --command ./scripts/headless-smoke.sh'
#   scripts/bisect.sh --good v0.1.0 --bad HEAD \
#       --cmd 'nix develop --command cargo test --locked --quiet'
#
# 既定の good は最新のタグ (`git describe --tags --abbrev=0`)、bad は HEAD、
# 既定の cmd は `nix develop --command cargo test --locked --quiet`。
# コマンドは失敗 (非0) を「壊れている」、成功 (0) を「正常」とみなす。
# bisect 終了後は元のブランチ/HEAD へ `git bisect reset` で復帰し、
# 最初の壊れた commit を表示する。
#
# オプション:
#   -g, --good REV   正常と分かっている commit (既定: 最新タグ)
#   -b, --bad REV    壊れていると分かっている commit (既定: HEAD)
#   -c, --cmd CMD    判定コマンド (sh -c で実行。非0で broken)
#       --self-test  git bisect 補助の自己テスト (一時リポジトリを作る)
set -euo pipefail

usage() {
    sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
}

good=""
bad="HEAD"
cmd="nix develop --command cargo test --locked --quiet"

self_test() {
    local tmp
    tmp="$(mktemp -d /tmp/misty-bisect-selftest-XXXXXX)"
    trap 'rm -rf "$tmp"' RETURN
    local script="$PWD/scripts/bisect.sh"
    [ -f "$script" ] || script="$0"
    script="$(cd "$(dirname "$script")" && pwd)/$(basename "$script")"
    (
        cd "$tmp"
        git init -q
        git config user.email selftest@example.com
        git config user.name selftest
        printf 'ok\n' > feature.txt
        git add feature.txt
        git commit -q -m good-1
        printf 'second\n' > second.txt
        git add second.txt
        git commit -q -m good-2
        printf 'broken\n' > feature.txt
        git commit -q -am broken-3
        local broken
        broken="$(git rev-parse HEAD)"
        printf 'also-broken\n' > other.txt
        git add other.txt
        git commit -q -m broken-4
        printf 'ok\n' > yet-another.txt
        git add yet-another.txt
        git commit -q -m good-5
        local before
        before="$(git rev-parse HEAD)"
        local out
        if ! out="$(bash "$script" --good HEAD~4 --bad HEAD --cmd 'grep -q "^ok$" feature.txt' 2>&1)"; then
            echo "self-test failed: bisect script exited non-zero" >&2
            echo "$out" >&2
            return 1
        fi
        local head_now
        head_now="$(git rev-parse HEAD)"
        if [ "$head_now" != "$before" ]; then
            echo "self-test failed: HEAD was not restored ($head_now != $before)" >&2
            return 1
        fi
        if ! echo "$out" | grep -q "$broken"; then
            echo "self-test failed: first bad commit not reported" >&2
            echo "$out" >&2
            return 1
        fi
        if git status --porcelain | grep -q .; then
            echo "self-test failed: worktree dirty after reset" >&2
            return 1
        fi
        echo "PASS: bisect self-test ($broken)"
    )
}

while [ $# -gt 0 ]; do
    case "$1" in
        -g|--good)
            [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
            good="$2"; shift 2 ;;
        -b|--bad)
            [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
            bad="$2"; shift 2 ;;
        -c|--cmd)
            [ $# -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
            cmd="$2"; shift 2 ;;
        --self-test)
            self_test
            exit $? ;;
        -h|--help)
            usage
            exit 0 ;;
        *)
            echo "unknown option: $1" >&2
            usage >&2
            exit 2 ;;
    esac
done

if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "bisect: not inside a git repository" >&2
    exit 2
fi

root="$(git rev-parse --show-toplevel)"
cd "$root"

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    echo "bisect: tracked files have uncommitted changes; commit or stash first" >&2
    exit 2
fi

if [ -z "$good" ]; then
    good="$(git describe --tags --abbrev=0 2>/dev/null || true)"
    if [ -z "$good" ]; then
        echo "bisect: --good is required when the repository has no tags" >&2
        exit 2
    fi
fi

if ! git rev-parse --verify --quiet "${good}^{commit}" >/dev/null; then
    echo "bisect: unknown good revision: $good" >&2
    exit 2
fi
if ! git rev-parse --verify --quiet "${bad}^{commit}" >/dev/null; then
    echo "bisect: unknown bad revision: $bad" >&2
    exit 2
fi

if git bisect start >/dev/null 2>&1; then
    :
else
    # 既存の bisect がある場合は中断状態からやり直す。
    git bisect reset >/dev/null 2>&1 || true
    git bisect start >/dev/null
fi
trap 'git bisect reset >/dev/null 2>&1 || true' EXIT

if [ "$(git rev-parse "$good^{commit}")" = "$(git rev-parse "$bad^{commit}")" ]; then
    echo "bisect: good and bad are the same commit ($good)" >&2
    exit 2
fi

# 判定コマンドが0なら good、非0なら bad。125はskip。
git bisect good "$good" >/dev/null
git bisect bad "$bad" >/dev/null

set +e
run_out="$(git bisect run sh -c "$cmd" 2>&1)"
run_rc=$?
set -e

# git のバージョンによって verdict 行は
#   "<sha> is the first bad commit"      (新しい git)
#   "<sha> is the first 'bad' commit"    (古い git; bad が引用される)
# と揺れるため、引用符の有無を許容して sha を取り出す。
first_bad="$(printf '%s\n' "$run_out" | grep -E "^[0-9a-f]{7,40} is the first .?bad.? commit" | head -n 1 | awk '{print $1}' || true)"
if [ "$run_rc" -ne 0 ] || [ -z "$first_bad" ]; then
    echo "bisect: git bisect run did not reach a verdict (rc=$run_rc)" >&2
    echo "$run_out" >&2
    exit 1
fi

git bisect reset >/dev/null 2>&1 || true
trap - EXIT

echo "first bad commit: $first_bad"
git --no-pager show --no-patch --format='  %h %s (%an, %ad)' --date=short "$first_bad"
