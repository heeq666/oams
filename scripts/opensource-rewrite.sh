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
first_before=$(git log --all --reverse --format=%ad --date=short | sed -n '1p')
last_before=$(git log --all --format=%ad --date=short | sed -n '1p')
size_before=$(du -sh .git | cut -f1)

# ---- 2. 要删的路径：品牌资产 + 品牌流水线脚本 + 真实数据截图 ---------------
PATHS=()
PATHS+=("assets/brand/nicebad-2026")          # 43 个品牌标识文件（含 1.35 MB .ai 源文件）

# logo-src/ 的判据：目录里凡是「内容提到该品牌源文件或品牌输出目录」的脚本都算品牌
# 流水线，一起删；不提到的（通用工具）留下。这些文件现在可能只在历史里存在，所以候选
# 路径从全部历史取，再逐个用「最后一次含它的提交」里的内容判一次。
LOGO_PATTERN='2026nicebad新logo\.ai|assets/brand/nicebad-2026|nicebad-(mark|wordmark|lockup|alphabet|sprite)'
LOGO_SCRIPTS=()
KEPT_SCRIPTS=()
while IFS= read -r p; do
  [ -z "$p" ] && continue
  c=""
  while IFS= read -r cand; do
    if git cat-file -e "$cand:$p" 2>/dev/null; then c="$cand"; break; fi
  done < <(git rev-list --all -- "$p" 2>/dev/null || true)
  [ -z "$c" ] && continue
  if git grep -q -E "$LOGO_PATTERN" "$c" -- "$p" 2>/dev/null; then
    LOGO_SCRIPTS+=("$p")
  else
    KEPT_SCRIPTS+=("$p")
  fi
done < <(git log --all --pretty=format: --name-only -- logo-src | sort -u)
echo "logo-src 判定（判据：内容提到品牌源文件/品牌输出目录/品牌文件名）"
if [ "${#LOGO_SCRIPTS[@]}" -gt 0 ]; then
  echo "  随之删除 ${#LOGO_SCRIPTS[@]} 个："
  printf '    - %s\n' "${LOGO_SCRIPTS[@]}"
else
  echo "  随之删除 0 个（该目录在 HEAD 上已不存在，历史里也没有命中判据的脚本）"
fi
if [ "${#KEPT_SCRIPTS[@]}" -gt 0 ]; then
  echo "  判据没命中、因此保留 ${#KEPT_SCRIPTS[@]} 个（通用工具，不含品牌内容）："
  printf '    - %s\n' "${KEPT_SCRIPTS[@]}"
fi
if [ "${#LOGO_SCRIPTS[@]}" -gt 0 ]; then PATHS+=("${LOGO_SCRIPTS[@]}"); fi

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
git repack -adf --window=250 --depth=50 --quiet >/dev/null 2>&1 || true

# ---- 5. 核对 --------------------------------------------------------------
# 下面全是只读统计，grep 没命中时返回 1 是正常结果，不是错误——关掉 -e 免得统计
# 反过来把脚本弄挂。
set +e
count_after=$(git rev-list --all --count)
first_after=$(git log --all --reverse --format=%ad --date=short | sed -n '1p')
last_after=$(git log --all --format=%ad --date=short | sed -n '1p')
size_after=$(du -sh .git | cut -f1)

# 工具文件自己写着这些形状（正则、示例），扫自己必然命中，一律排除——
# 与 scripts/opensource-check.sh 的做法一致。
TOOL=':(exclude)scripts/opensource-redact.txt'
TOOL2=':(exclude)scripts/opensource-rewrite.sh'
hits() { git grep -l -I -E "$1" -- . "$TOOL" "$TOOL2" 2>/dev/null | wc -l | tr -d ' '; }
hits_all() { git rev-list --all | while read -r c; do git grep -l -I -E "$1" "$c" -- . "$TOOL" "$TOOL2" 2>/dev/null; done | wc -l | tr -d ' '; }

# 口令：连接串里凡是口令不是 change-me（或文档示例 pw / pass / workhub_test_pw）的都算残留
# 占位符也要放过：文档里写成 `<口令>` / `PASSWORD` / 带省略号的一律不算残留，
# 否则「描述形状的报告」会被自己的扫描器判成泄漏（本轮就踩过）。
leak_pw=$(git grep -h -I -o -E 'postgresql://[a-z]+:[^@]+@' -- . "$TOOL" "$TOOL2" 2>/dev/null \
  | grep -v -E ':(change-me|pw|pass|workhub_test_pw)@' \
  | grep -v -E '(<|>|…|\.\.\.|PASSWORD|口令)' | wc -l | tr -d ' ')
leak_env=$(git grep -h -I -o -E 'POSTGRES_PASSWORD=[^[:space:]\\]+' -- . "$TOOL" "$TOOL2" 2>/dev/null \
  | grep -v -E '=(change-me|pw|workhub_test_pw)$' \
  | grep -v -E '(<|>|…|PASSWORD|口令)' | wc -l | tr -d ' ')
# 内网地址用严格四段判，避免把文档里描述形状的 `192.168.x.x` 也算成泄漏
LAN='(192\.168|10|172\.(1[6-9]|2[0-9]|3[01]))\.[0-9]{1,3}\.[0-9]{1,3}'

cat <<EOF

== 核对（重写后 HEAD 上，以及全部历史里）

  提交数          : $count_before → $count_after （应相等）
  最早提交日期    : $first_before → $first_after
  最新提交日期    : $last_before → $last_after
  .git 体积       : $size_before → $size_after

  HEAD 命中数（应为 0）
    品牌词        : $(hits 'nicebad|NICEBAD|Nicebad') 个文件
    未替换口令    : $leak_pw 处连接串 + $leak_env 处 POSTGRES_PASSWORD
    内网地址      : $(hits "$LAN") 个文件
    主机名        : $(hits 'CHINAMI-') 个文件
    本机用户名    : $(hits 'heeq') 个文件
    品牌目录      : $(git ls-files | grep -c -E '^(assets/brand|logo-src)/' || true) 个文件

  全部历史命中数（应为 0）
    品牌词        : $(hits_all 'nicebad|NICEBAD|Nicebad') 个文件次
    内网地址      : $(hits_all "$LAN") 个文件次
    本机用户名    : $(hits_all 'heeq') 个文件次
EOF

echo
echo "== git fsck"
git fsck --no-progress --no-dangling && echo "  fsck OK"

echo
echo "== 交付物：git count-objects"
git count-objects -vH | sed 's/^/  /'
echo
set -e
echo "重写完成：${TARGET_ABS}（未推送、主仓未动）"
echo "下一步自检：cd $TARGET_ABS && bash scripts/opensource-check.sh"
