#!/usr/bin/env bash
# scripts/opensource-rewrite.sh —— 开源前历史重写（默认干跑在 /tmp，绝不碰主仓）
#
# 用法：
#   bash scripts/opensource-rewrite.sh                 # clone 到 /tmp/workhub-rewrite 并重写
#   bash scripts/opensource-rewrite.sh /tmp/别的目录     # 指定目标
#   FORCE=1 bash scripts/opensource-rewrite.sh         # 目标已存在时先删掉重建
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
WITH_STATIC_BRAND=0
for arg in "$@"; do
  case "$arg" in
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

# 规则文件是**纯规则行**：filter-repo 不认注释，任何不带 ==> 的行都会被当成
# 「裸字面量 → ***REMOVED***」规则（踩过：规则文件里写了单独一行 #，结果全仓的 #
# 都被替换成 ***REMOVED***，脚本第一行 shebang 当场坏掉）。所以
# scripts/opensource-redact.txt 与本机私有规则里只放规则，说明文字放脚本里。
#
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

# 真名 / 用户名 / 真主机名不写在仓库里：它们在**本机私有规则**中，这里合并进
# --replace-text。私有规则必须存在（否则重写完还是带着真名），且必须被 git 忽略。
LOCAL_RULES=""
for candidate in "${WORKHUB_OPENSOURCE_RULES:-}" \
                 "$ROOT/tmp/opensource-rules.txt" \
                 "$ROOT/.artifacts/opensource-rules.txt"; do
  if [ -n "$candidate" ] && [ -f "$candidate" ]; then LOCAL_RULES="$candidate"; break; fi
done
if [ -z "$LOCAL_RULES" ]; then
  echo "找不到本机私有规则（真名/真主机名）。放一份到 tmp/opensource-rules.txt，或设 WORKHUB_OPENSOURCE_RULES。" >&2
  exit 4
fi
if ! git check-ignore -q -- "$LOCAL_RULES" 2>/dev/null; then
  echo "拒绝执行：私有规则 $LOCAL_RULES 没有被 git 忽略，可能被提交。" >&2
  exit 2
fi
# 从私有规则取「真名 / 真主机名」匹配式，供第 5 步核对用（字面量取字面量，regex: 取正则）。
names_pattern=""
while IFS= read -r line; do
  case "$line" in ''|'#'*) continue ;; esac
  case "$line" in
    regex:*) body="${line#regex:}"; pat="${body%%==>*}" ;;
    *)       pat="${line%%==>*}" ;;
  esac
  [ -n "$pat" ] || continue
  if [ -z "$names_pattern" ]; then names_pattern="$pat"; else names_pattern="$names_pattern|$pat"; fi
done < "$LOCAL_RULES"
[ -n "$names_pattern" ] || { echo "私有规则是空的：$LOCAL_RULES" >&2; exit 4; }

# 通用规则 + 私有规则拼成一份临时文件交给 filter-repo。
RULES_ALL="$(mktemp -t wh-redact)"
trap 'rm -f "$RULES_ALL"' EXIT
cat "$REDACT" >"$RULES_ALL"
echo "" >>"$RULES_ALL"
cat "$LOCAL_RULES" >>"$RULES_ALL"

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
PATHS+=("assets/brand")                       # 43 个品牌标识文件（含 1.35 MB .ai 源文件）

# logo-src/ 整目录走。曾经想过按内容判据只删「提到品牌源文件」的那几个，负责人否了，
# 理由是对的：判据只覆盖正则写到的部分，没命中不等于干净——这些脚本本来就是给那个
# 客户品牌生成资产的，生成对象都不在仓里了。历史里有 22 条 logo-src/ 路径，整棵删。
PATHS+=("logo-src")

# 3 张带真实经营数据的截图（真实款号 / 内部预算 / 人名），见
# docs/reports/20261101-opensource-assets-audit.md
PATHS+=(
  "assets/review/2026-10-29-modules/07-table.png"
  "assets/review/2026-10-29-modules/10-evidence_gallery.png"
  "assets/review/2026-10-29-modules/13-activity_feed.png"
)

# 大二进制整目录移出（负责人 m01606 定）：截图目录 5 张合 911K，原型图 1.05MB。
# 核过没有文档内嵌引用它们，只在报告的表格里被提到，删了不出死链。这两条以前挂在
# --with-brand-screenshots 开关下，现在无条件移出。
PATHS+=(
  "assets/screenshots/2026-10-26-tokens"
  "docs/prototypes/glass-board.png"
)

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
echo "== 第二步：--replace-text 替换口令 / 内网地址 / 真名与真主机名（通用规则 + 本机私有规则）"
"$FILTER_REPO" --replace-text "$RULES_ALL" --prune-empty never --force >/dev/null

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
    真名/品牌/主机: $(hits "$names_pattern") 个文件（词表见私有规则）
    未替换口令    : $leak_pw 处连接串 + $leak_env 处 POSTGRES_PASSWORD
    内网地址      : $(hits "$LAN") 个文件
    品牌目录      : $(git ls-files | grep -c -E '^(assets/brand|logo-src)/' || true) 个文件

  全部历史命中数（应为 0）
    真名/品牌/主机: $(hits_all "$names_pattern") 个文件次
    内网地址      : $(hits_all "$LAN") 个文件次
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
