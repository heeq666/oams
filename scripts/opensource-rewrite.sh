#!/usr/bin/env bash
# scripts/opensource-rewrite.sh —— 开源前历史重写（默认干跑在 /tmp，绝不碰主仓）
#
# 用法：
#   bash scripts/opensource-rewrite.sh                 # clone 到 /tmp/workhub-rewrite 并重写
#   bash scripts/opensource-rewrite.sh /tmp/别的目录     # 指定目标
#   FORCE=1 bash scripts/opensource-rewrite.sh         # 目标已存在时先删掉重建
#   bash scripts/opensource-rewrite.sh --with-brand-screenshots   # 额外删 5 张顶栏带品牌的截图
#   bash scripts/opensource-rewrite.sh --with-static-brand        # 额外删 2 张随程序发布的品牌 logo
#
# 这个脚本只做三件事：clone、删路径、替换文本。它**不推送、不改主仓**——所有操作都在
# 目标目录里。重写保留作者与提交日期（filter-repo 默认行为），并且用 --prune-empty never
# 保证提交数不变（删路径后变成空提交的那些也留着，好核对）。
#
# 依赖：git-filter-repo。脚本按这个顺序找：$GIT_FILTER_REPO → PATH → .venv/bin/。

set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "不在 git 仓库里" >&2; exit 2; }

# ---- 目标目录与开关 -------------------------------------------------------
TARGET=""
WITH_BRAND_SCREENSHOTS=0
WITH_STATIC_BRAND=0
for arg in "$@"; do
  case "$arg" in
    --with-brand-screenshots) WITH_BRAND_SCREENSHOTS=1 ;;
    --with-static-brand)      WITH_STATIC_BRAND=1 ;;
    -h|--help)                sed -n '2,20p' "$0"; exit 0 ;;
    -*)                       echo "不认识的参数：$arg" >&2; exit 2 ;;
    *)                        TARGET="$arg" ;;
  esac
done
TARGET="${TARGET:-/tmp/workhub-rewrite}"

# ---- 护栏：绝不就地重写 ---------------------------------------------------
TARGET_ABS="$(cd "$(dirname "$TARGET")" 2>/dev/null && pwd)/$(basename "$TARGET")"
case "$TARGET_ABS" in
  "$ROOT"|"$ROOT"/*)
    echo "拒绝执行：目标 $TARGET_ABS 就是主仓（或主仓内部）。这个脚本只在克隆上干跑。" >&2
    exit 3 ;;
esac
# 自我嵌套：已经重写过的克隆里 assets/brand 早就没了，再跑一次没有意义，且容易把
# 「重写后的仓库」当成源。判据是 filter-repo 留下的记账目录。
if [ -d "$TARGET_ABS/.git/filter-repo" ]; then
  echo "拒绝执行：$TARGET_ABS 已经是重写过的仓库（有 .git/filter-repo）。换个目标目录。" >&2
  exit 3
fi
if [ -e "$TARGET_ABS" ]; then
  if [ "${FORCE:-0}" = "1" ]; then rm -rf "$TARGET_ABS"; else
    echo "目标已存在：$TARGET_ABS。先删掉，或 FORCE=1 重跑。" >&2; exit 3
  fi
fi

# ---- filter-repo ----------------------------------------------------------
FILTER_REPO="${GIT_FILTER_REPO:-}"
if [ -z "$FILTER_REPO" ]; then
  if command -v git-filter-repo >/dev/null 2>&1; then FILTER_REPO="$(command -v git-filter-repo)"
  elif [ -x "$ROOT/.venv/bin/git-filter-repo" ]; then FILTER_REPO="$ROOT/.venv/bin/git-filter-repo"
  else echo "找不到 git-filter-repo。装法：uv pip install --python .venv/bin/python git-filter-repo" >&2; exit 4
  fi
fi
REDACT="$ROOT/scripts/opensource-redact.txt"
[ -f "$REDACT" ] || { echo "缺少规则文件：$REDACT" >&2; exit 4; }

echo "源仓库 : $ROOT"
echo "目标   : $TARGET_ABS"
echo "filter : $FILTER_REPO ($("$FILTER_REPO" --version 2>/dev/null))"
echo

# ---- 1. 克隆 --------------------------------------------------------------
git clone --no-local --quiet "$ROOT" "$TARGET_ABS"
cd "$TARGET_ABS"

count_before=$(git rev-list --all --count)
first_before=$(git log --all --reverse --format=%ad --date=short | head -1)
last_before=$(git log --all --format=%ad --date=short | head -1)
size_before=$(du -sh .git | cut -f1)

# ---- 2. 要删的路径：品牌资产 + 品牌流水线脚本 + 真实数据截图 ---------------
PATHS=()
PATHS+=("assets/brand/nicebad-2026")          # 43 个品牌标识文件（含 1.35 MB .ai 源文件）

# logo-src/ 的判据：这个目录里凡是「内容提到该品牌源文件或品牌输出目录」的脚本都算
# 品牌流水线，一起删；不提到的（通用工具）留下。下面列出命中的，供复核。
LOGO_SCRIPTS=()
while IFS= read -r p; do
  [ -n "$p" ] && LOGO_SCRIPTS+=("$p")
done < <(git grep -l -E '2026nicebad新logo\.ai|assets/brand/nicebad-2026|nicebad-(mark|wordmark|lockup)' -- logo-src 2>/dev/null || true)
echo "logo-src 判定：$(( ${#LOGO_SCRIPTS[@]} )) 个文件命中品牌判据，随之删除："
printf '  - %s\n' "${LOGO_SCRIPTS[@]:-（无）}"
PATHS+=("${LOGO_SCRIPTS[@]}")

# 3 张带真实经营数据的截图（真实款号 / 内部预算 / 人名），见
# docs/reports/20261101-opensource-assets-audit.md
PATHS+=(
  "assets/review/2026-10-29-modules/07-table.png"
  "assets/review/2026-10-29-modules/10-evidence_gallery.png"
  "assets/review/2026-10-29-modules/13-activity_feed.png"
)

if [ "$WITH_BRAND_SCREENSHOTS" = "1" ]; then
  PATHS+=(
    "assets/screenshots/2026-10-26-tokens/board-1024.png"
    "assets/screenshots/2026-10-26-tokens/board-1440.jpg"
    "assets/screenshots/2026-10-26-tokens/board-768.png"
    "assets/screenshots/2026-10-26-tokens/reviews-1440.jpg"
    "assets/screenshots/2026-10-26-tokens/settings-1440.jpg"
  )
fi
if [ "$WITH_STATIC_BRAND" = "1" ]; then
  PATHS+=("app/workhub/static/brand/logo.png" "app/workhub/static/brand/logo-login.png")
fi

FILTER_ARGS=()
for p in "${PATHS[@]}"; do FILTER_ARGS+=(--path "$p"); done

# ---- 3. 第一步：从全历史删路径 --------------------------------------------
echo
echo "== 第一步：--invert-paths 删除 ${#PATHS[@]} 个路径"
"$FILTER_REPO" --invert-paths "${FILTER_ARGS[@]}" --prune-empty never --force >/dev/null

# ---- 4. 第二步：全历史替换文本（规则见 scripts/opensource-redact.txt） ------
echo "== 第二步：--replace-text 替换口令 / 内网地址 / 主机名 / 用户名 / 品牌词"
"$FILTER_REPO" --replace-text "$REDACT" --prune-empty never --force >/dev/null

git reflog expire --expire=now --all >/dev/null 2>&1 || true
git gc --prune=now --quiet >/dev/null 2>&1 || true

# ---- 5. 核对 --------------------------------------------------------------
count_after=$(git rev-list --all --count)
first_after=$(git log --all --reverse --format=%ad --date=short | head -1)
last_after=$(git log --all --format=%ad --date=short | head -1)
size_after=$(du -sh .git | cut -f1)

hits() { git grep -l -I -E "$1" -- . 2>/dev/null | wc -l | tr -d ' '; }
hits_all() { git rev-list --all | while read -r c; do git grep -l -I -E "$1" "$c" -- . 2>/dev/null; done | wc -l | tr -d ' '; }

# 口令：连接串里凡是口令不是 change-me 的，都算残留
leak_pw=$(git grep -h -I -o -E 'postgresql://(postgres|workhub):[^@[:space:]]+@' -- . 2>/dev/null | grep -v ':change-me@' | wc -l | tr -d ' ')
leak_env=$(git grep -h -I -o -E 'POSTGRES_PASSWORD=[^[:space:]\\]+' -- . 2>/dev/null | grep -v -E '=(change-me|pw|workhub_test_pw)$' | wc -l | tr -d ' ')

cat <<EOF

== 核对（重写后 HEAD 上，以及全部历史里）

  提交数          : $count_before → $count_after （应相等）
  最早提交日期    : $first_before → $first_after
  最新提交日期    : $last_before → $last_after
  .git 体积       : $size_before → $size_after

  HEAD 命中数（应为 0）
    品牌词        : $(hits 'nicebad|NICEBAD|Nicebad') 个文件
    未替换口令    : $leak_pw 处连接串 + $leak_env 处 POSTGRES_PASSWORD
    内网地址      : $(hits '192\.168\.|10\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}|172\.(1[6-9]|2[0-9]|3[01])\.') 个文件
    主机名        : $(hits 'CHINAMI-') 个文件
    本机用户名    : $(hits 'heeq') 个文件
    品牌目录      : $(git ls-files | grep -c -E '^(assets/brand|logo-src)/' || true) 个文件

  全部历史命中数（应为 0）
    品牌词        : $(hits_all 'nicebad|NICEBAD|Nicebad') 个文件次
    内网地址      : $(hits_all '192\.168\.') 个文件次
    本机用户名    : $(hits_all 'heeq') 个文件次
EOF

echo
echo "== git fsck"
git fsck --no-progress --no-dangling && echo "  fsck OK"

echo
echo "== 交付物：git count-objects"
git count-objects -vH | sed 's/^/  /'
echo
echo "重写完成：$TARGET_ABS（未推送、主仓未动）"
echo "下一步自检：cd $TARGET_ABS && bash scripts/opensource-check.sh"
