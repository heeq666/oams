#!/usr/bin/env bash
# scripts/opensource-rewrite.sh —— 开源前历史重写（默认干跑在 /tmp，绝不碰主仓）
#
# 用法：
#   bash scripts/opensource-rewrite.sh                 # clone 到 /tmp/workhub-rewrite 并重写
#   bash scripts/opensource-rewrite.sh /tmp/别的目录     # 指定目标
#   FORCE=1 bash scripts/opensource-rewrite.sh         # 目标已存在时先删掉重建
#   bash scripts/opensource-rewrite.sh --with-static-brand        # 额外删 2 张随程序发布的品牌 logo
#
# 这个脚本只做四件事：clone、删路径、替换文本、统一提交身份。它**不推送、不改主仓**——所有
# 操作都在目标目录里。重写保留提交日期（filter-repo 默认行为），并且用 --prune-empty never
# 保证提交数不变（删路径后变成空提交的那些也留着，好核对）。
#
# 身份映射表在 scripts/opensource-mailmap.txt（--mailmap，作者与提交人一起改）。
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
# 这一道**故意不受 FORCE 影响**（FORCE 只覆盖「普通目录已存在」）：判定「已经是重写产物」
# 靠的是克隆里的记账目录，删了重跑就等于拿产物当源。所以报错要把下一步说明白。
if [ -d "$TARGET_ABS/.git/filter-repo" ]; then
  cat >&2 <<REFUSED
拒绝执行：$TARGET_ABS 里已经有一个重写过的仓库（它自带 .git/filter-repo 记账目录）。
这个目录是上一次的产物，不是可以再重写的源；FORCE=1 也覆盖不了这一道，免得拿产物当源。
下一步（二选一）：
  rm -rf "$TARGET_ABS"    # 删掉旧产物，再按原命令重跑
  bash $0 "${TARGET_ABS%/}-$(date +%m%d%H%M)"   # 或者直接换个目标目录
REFUSED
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
# 提交身份映射表（作者与提交人都并线到开源账号），与规则表一样进版本库。
MAILMAP="$ROOT/scripts/opensource-mailmap.txt"
[ -f "$MAILMAP" ] || { echo "缺少身份映射文件：$MAILMAP" >&2; exit 4; }

# 真名 / 用户名 / 真主机名**不写进仓库**：它们在「本机私有规则」里（gitignore 掉的那份），
# 运行时与公开规则拼成一份临时文件再喂给 --replace-text。拿不到私有规则时脚本照样能跑
# （克隆出来的仓库、别人机器上就是没有），只是第 5 步会明说「真名没验」。
LOCAL_RULES=""
for candidate in "${OAMS_OPENSOURCE_RULES:-}" \
                 "$ROOT/tmp/opensource-rules.txt" \
                 "$ROOT/.artifacts/opensource-rules.txt"; do
  if [ -n "$candidate" ] && [ -f "$candidate" ]; then LOCAL_RULES="$candidate"; break; fi
done
# 从私有规则取「真名 / 真主机名」匹配式，供第 5 步核对用（字面量取字面量，regex: 取正则）。
names_pattern=""
if [ -n "$LOCAL_RULES" ]; then
  if ! git check-ignore -q -- "$LOCAL_RULES" 2>/dev/null; then
    echo "拒绝执行：私有规则 $LOCAL_RULES 没有被 git 忽略，可能被提交。" >&2
    exit 2
  fi
  while IFS= read -r line; do
    case "$line" in ''|'#'*) continue ;; esac
    case "$line" in
      regex:*) body="${line#regex:}"; pat="${body%%==>*}" ;;
      *)       pat="${line%%==>*}" ;;
    esac
    [ -n "$pat" ] || continue
    if [ -z "$names_pattern" ]; then names_pattern="$pat"; else names_pattern="$names_pattern|$pat"; fi
  done < "$LOCAL_RULES"
else
  echo "提醒：没有本机私有规则（真名 / 真主机名 / 本机账户名的形状）。这次只喂公开规则，" >&2
  echo "      重写后仍会带着真名，只能用于试跑；正式执行必须放一份到 tmp/opensource-rules.txt" >&2
  echo "      或设 OAMS_OPENSOURCE_RULES。" >&2
fi

# 提交信息里的内部痕迹（目录名、容器名、内网地址）走单独一份规则表：
# --replace-text 只改文件内容，**不改提交信息**，而历史里最脏的恰恰是提交信息——
# 2026-11-11 实测：文件内容全清，`git log -p` 里仍有 5 处客户名、28 处旧目录名。
MSG_RULES="$ROOT/scripts/opensource-message-rules.txt"
MSG_RULES_ALL="$(mktemp -t oams-msg)"
trap 'rm -f "$RULES_ALL" "$MSG_RULES_ALL"' EXIT
[ -f "$MSG_RULES" ] && cat "$MSG_RULES" >"$MSG_RULES_ALL"
# 客户名这类「不能写进公开仓」的词，从本机私有规则旁的私有信息表补进来
# （tmp/opensource-message-rules.txt，已被 .gitignore 忽略）。
for candidate in "${OAMS_OPENSOURCE_MESSAGE_RULES:-}" "$ROOT/tmp/opensource-message-rules.txt"; do
  if [ -n "$candidate" ] && [ -f "$candidate" ]; then
    if git check-ignore -q -- "$candidate" 2>/dev/null; then
      printf '\n' >>"$MSG_RULES_ALL"; cat "$candidate" >>"$MSG_RULES_ALL"
    else
      echo "拒绝执行：提交信息私有规则 $candidate 没有被 git 忽略，可能被提交。" >&2
      exit 2
    fi
    break
  fi
done
# --replace-message 只认一个文件（传两个会被当成多余参数报错），所以这里拼成一份。
if ! grep -q . "$MSG_RULES_ALL"; then
  echo "提醒：没有提交信息规则（scripts/opensource-message-rules.txt 与私有那份都缺），" >&2
  echo "      重写后提交信息里的旧目录名会原样留着。" >&2
fi

# 通用规则 + 私有规则拼成一份临时文件交给 filter-repo；临时文件放 /tmp，绝不落进仓库。
RULES_ALL="$(mktemp -t oams-redact)"
trap 'rm -f "$RULES_ALL"' EXIT
cat "$REDACT" >"$RULES_ALL"
if [ -n "$LOCAL_RULES" ]; then
  printf '\n' >>"$RULES_ALL"
  cat "$LOCAL_RULES" >>"$RULES_ALL"
fi

# --replace-message 只认一个文件（传两个会被当成多余参数报错），所以这里拼成一份：
# 文件内容的通用规则 + 提交信息专有规则。trap 在第一次 mktemp 之后已经设过，这里只补文件。
MSG_ALL="$(mktemp -t oams-msg-all)"
trap 'rm -f "$RULES_ALL" "$MSG_RULES_ALL" "$MSG_ALL"' EXIT
cat "$RULES_ALL" "$MSG_RULES_ALL" >"$MSG_ALL"

echo "源仓库 : $ROOT"
echo "目标   : $TARGET_ABS"
echo "filter : $FILTER_REPO ($("$FILTER_REPO" --version 2>/dev/null))"
echo

# ---- 1. 克隆 --------------------------------------------------------------
git clone --no-local --quiet "$ROOT" "$TARGET_ABS"
cd "$TARGET_ABS"

# 钉住被重写的提交：不钉就取克隆那一刻的分支顶端——别人在同一分钟里提交一笔，
# 产物与主仓树在 tree-diff 上就会出现「规则解释不了的差异」（2026-11-02 红了 2 处）。
# REF 只在临时克隆里 reset --hard，绝不碰主仓。
if [ -n "${OAMS_REWRITE_REF:-}" ]; then
  git reset --hard --quiet "$OAMS_REWRITE_REF"
  echo "钉住提交: $OAMS_REWRITE_REF → $(git rev-parse --short HEAD)"
fi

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

# assets/review/ 整目录走。这套东西是内部评审页（figma-reorg 的令牌表、模块评审图）：
# 316cf3a 已经把整套从工作树搬去 .local-backups/internal-figma/assets-review/，HEAD 里
# 本来就没有——它们只存在于历史。早先只删 2026-10-29-modules/ 下三张带真实经营数据的
# 截图（真实款号 / 内部预算 / 人名，见 docs/reports/20261101-opensource-assets-audit.md），
# 其余 13 个文件仍留在历史里：谁 clone 公开仓再 checkout 一个旧提交，就能看到令牌表与
# 整批评审图。「只漏几张」和「内部件不进公开仓」是两回事，所以按整目录删，不再逐张列举。
PATHS+=("assets/review")

# integrations/ 整目录走。商品中心接入的外壳插件（dsh-product-hub-mcp：package.json 里写着
# 「局域网只读 MCP 查询商品、开发打样、SKC、核价…」、cordis.patch.yml、locale/zh.json），
# b2bde5d 已从工作树删除，历史里一并删。删文件不等于删历史：只删工作树的话，公开仓里
# git log --all 照样能翻出这份指向已下线服务的插件清单。整目录删（不只写子目录那一层），
# 将来再往 integrations/ 放东西也一并走这条路。
PATHS+=("integrations")

# 大二进制整目录移出（负责人 m01606 定）：截图目录 5 张合 911K，原型图 1.05MB。
# 核过没有文档内嵌引用它们，只在报告的表格里被提到，删了不出死链。这两条以前挂在
# --with-brand-screenshots 开关下，现在无条件移出。
PATHS+=(
  "assets/screenshots/2026-10-26-tokens"
  "docs/prototypes/glass-board.png"
)

# 内部决策记录与产品中心手册（2026-11-02 定）：docs/reports/ 整目录移出——它是当时的
# 内部记录，写着真实款号、内部预算、真名与主机名，本身就不该进开源仓；产品中心那两本
# 手册描述的是已下线的数据中心接入，windows-server 与 opensource-publish 连着真主机名
# 与发布路径，四本都整篇移出（不是删字，是那份文档不公开）。
PATHS+=(
  "docs/reports"
  "docs/runbooks/product-hub-data-access.md"
  "docs/runbooks/product-hub-mcp-setup-journey.md"
  "docs/runbooks/windows-server-deployment.md"
  "docs/runbooks/opensource-publish.md"
)

# 四个自检/重写工具文件本身也不进交付物：它们写着匹配用的正则、示例、开源账号与真名
# 形状，公开出去等于把「我们怎么搜自己」一并公开。
#
# 删的只是重写仓里的副本，不影响本脚本运行：REDACT / MAILMAP 读的都是 $ROOT/scripts/
# 下的主仓文件，filter-repo 的 --replace-text / --mailmap 用的就是主仓那一份。但要在
# 重写仓里跑自检，必须先从主仓临时拷进去（这两条命令写在末尾「下一步」里）：
#   cp scripts/opensource-check.sh scripts/opensource-redact.txt "$TARGET_ABS/scripts/"
PATHS+=(
  "scripts/opensource-check.sh"
  "scripts/opensource-redact.txt"
  "scripts/opensource-rewrite.sh"
  "scripts/opensource-mailmap.txt"
  "scripts/opensource-message-rules.txt"
)

# 顶栏与登录页那两张 logo：历史里有两段路径——改名（2246121）之前是
# app/workhub/static/brand/，之后是 app/oams/static/brand/，两段都要删，
# 只写新路径的话老提交里的客户 logo 会原样留下来。
if [ "$WITH_STATIC_BRAND" = "1" ]; then
  PATHS+=(
    "app/workhub/static/brand/logo.png"
    "app/workhub/static/brand/logo-login.png"
    "app/oams/static/brand/logo.png"
    "app/oams/static/brand/logo-login.png"
  )
fi

FILTER_ARGS=()
for p in "${PATHS[@]}"; do FILTER_ARGS+=(--path "$p"); done

# ---- 3. 第一步：从全历史删路径 --------------------------------------------
echo
echo "== 第一步：--invert-paths 删除 ${#PATHS[@]} 个路径"
"$FILTER_REPO" --invert-paths "${FILTER_ARGS[@]}" --prune-empty never --force >/dev/null

# ---- 4. 第二步：全历史替换文本 + 统一提交身份 ------------------------------
# 同一次 filter-repo 跑里做两件事：--replace-text 只动文件内容，--mailmap 只动
# 作者/提交人/tagger 三个字段，两者互不干扰；顺序上先内容后身份（参数顺序即语义）。
echo "== 第二步：--replace-text 替换口令 / 内网地址 / 真名与真主机名（通用规则 + 本机私有规则）"
echo "   --mailmap 把 5 个历史身份并线到 heeq666 <263741288+heeq666@users.noreply.github.com>"
"$FILTER_REPO" --replace-text "$RULES_ALL" --replace-message "$MSG_ALL" \
  --mailmap "$MAILMAP" --prune-empty never --force >/dev/null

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
# 身份并线后应当只剩一个「名字 <邮箱>」——作者与提交人各查一次。
authors_after=$(git log --all --format='%an <%ae>' | sort -u | tr '\n' ';' | sed 's/;$//')
committers_after=$(git log --all --format='%cn <%ce>' | sort -u | tr '\n' ';' | sed 's/;$//')

# 工具文件自己写着这些形状（正则、示例、开源账号），扫自己必然命中，一律排除——
# 与 scripts/opensource-check.sh 的做法一致。
TOOL=':(exclude)scripts/opensource-redact.txt'
TOOL2=':(exclude)scripts/opensource-rewrite.sh'
TOOL3=':(exclude)scripts/opensource-mailmap.txt'
hits() { git grep -l -I -E "$1" -- . "$TOOL" "$TOOL2" "$TOOL3" 2>/dev/null | wc -l | tr -d ' '; }
hits_all() { git rev-list --all | while read -r c; do git grep -l -I -E "$1" "$c" -- . "$TOOL" "$TOOL2" "$TOOL3" 2>/dev/null; done | wc -l | tr -d ' '; }

# 口令：按「值」判，不按整行判；真有残留就点名 file:line，没有就写 0 处。
# 放过的形状是可枚举的（不猜）：
#   ① 已知示例值 change-me / pw / pass / *_test_pw（夹具与文档示例的约定名，如 oams_test_pw）；
#   ② 占位符：含 < > … ... ，写「口令」/PASSWORD/YOUR，或被引号包住；
#   ③ 变量 $VAR / ${VAR}——值运行期才定，仓库里本来就不知道。
# 踩过的坑（负责人 2026-11-01 指出）：env 那栏原来把整条 `POSTGRES_PASSWORD=xxx` 拿去
# grep -v PASSWORD，于是恒为 0——「0 处」是瞎的。现在先把值抠出来再判。
PW_EXAMPLE='^(change-me|pw|pass|.*_test_pw)$'
_pw_allowed() {  # $1=口令值；是示例/占位/变量则返回 0
  case "$1" in
    ''|*'<'*|*'>'*|*'…'*|*'...'*|*'口令'*|*PASSWORD*|*YOUR*) return 0 ;;
    '$'*|\"*|\'*) return 0 ;;
  esac
  printf '%s\n' "$1" | grep -q -E "$PW_EXAMPLE" && return 0
  return 1
}
leak_pw_lines() {  # ${1:-leak} 只列真残留；allowed 只列被放行的（只为报数）
  _want_leak=1; [ "${1:-leak}" = allowed ] && _want_leak=0
  git grep -n -I -o -E 'postgresql://[a-z]+:[^@]+@' -- . "$TOOL" "$TOOL2" 2>/dev/null \
    | while IFS= read -r hit; do
        _loc=$(printf '%s\n' "$hit" | sed -E 's/^(.*):postgresql:[^ ]*$/\1/')
        _val=$(printf '%s\n' "$hit" | sed -E 's/^.*postgresql:\/\/[a-z]+:([^@]*)@$/\1/')
        if _pw_allowed "$_val"; then
          [ "$_want_leak" = 0 ] && printf '%s  值=%s\n' "$_loc" "$_val"
        else
          [ "$_want_leak" = 1 ] && printf '%s  值=%s\n' "$_loc" "$_val"
        fi
      done
}
leak_env_lines() {
  _want_leak=1; [ "${1:-leak}" = allowed ] && _want_leak=0
  git grep -n -I -o -E 'POSTGRES_PASSWORD=[^[:space:]\\]+' -- . "$TOOL" "$TOOL2" 2>/dev/null \
    | while IFS= read -r hit; do
        _loc=$(printf '%s\n' "$hit" | sed -E 's/^(.*):POSTGRES_PASSWORD=.*$/\1/')
        _val=$(printf '%s\n' "$hit" | sed -E 's/^.*POSTGRES_PASSWORD=//' \
          | sed -E "s/^[\\\"'\`]+//" \
          | sed -E 's/[^A-Za-z0-9_.$-].*$//')
        if _pw_allowed "$_val"; then
          [ "$_want_leak" = 0 ] && printf '%s  值=%s\n' "$_loc" "$_val"
        else
          [ "$_want_leak" = 1 ] && printf '%s  值=%s\n' "$_loc" "$_val"
        fi
      done
}
leak_pw_list=$(leak_pw_lines)
leak_env_list=$(leak_env_lines)
leak_pw=$(printf '%s' "$leak_pw_list" | grep -c .)
leak_env=$(printf '%s' "$leak_env_list" | grep -c .)
if [ "$leak_pw" -gt 0 ] || [ "$leak_env" -gt 0 ]; then
  leak_detail=$(printf '%s\n%s\n' "$leak_pw_list" "$leak_env_list" | grep . | sed 's/^/          → /')
else
  leak_ok=$(( $(leak_pw_lines allowed | grep -c .) + $(leak_env_lines allowed | grep -c .) ))
  leak_detail="          （0 处；另有 $leak_ok 处示例/占位已按白名单放行：*_test_pw、\$VAR、<占位>）"
fi
# 内网地址用严格四段判，避免把文档里描述形状的 `192.168.x.x` 也算成泄漏
LAN='(192\.168|10|172\.(1[6-9]|2[0-9]|3[01]))\.[0-9]{1,3}\.[0-9]{1,3}'
# 真名那一栏要看有没有私有规则：没有就不扫（空正则会匹配一切），明说「未验」。
if [ -n "$names_pattern" ]; then
  names_head="$(hits "$names_pattern") 个文件"
  names_all="$(hits_all "$names_pattern") 个文件次"
else
  names_head="未验（没有本机私有规则）"
  names_all="未验（没有本机私有规则）"
fi

cat <<EOF

== 核对（重写后 HEAD 上，以及全部历史里）

  提交数          : $count_before → $count_after （应相等）
  最早提交日期    : $first_before → $first_after
  最新提交日期    : $last_before → $last_after
  .git 体积       : $size_before → $size_after
  作者唯一身份    : $authors_after
  提交人唯一身份  : $committers_after

  HEAD 命中数（应为 0）
    真名/品牌/主机: $names_head （词表来自本机私有规则）
    未替换口令    : $leak_pw 处连接串 + $leak_env 处 POSTGRES_PASSWORD
$leak_detail
    内网地址      : $(hits "$LAN") 个文件
    品牌目录      : $(git ls-files | grep -c -E '^(assets/brand|logo-src)/' || true) 个文件

  全部历史命中数（应为 0）
    真名/品牌/主机: $names_all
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
echo "下一步自检（自检脚本与规则表已在重写时移出，先从主仓拷回临时副本）："
echo "  cp scripts/opensource-check.sh scripts/opensource-redact.txt \"$TARGET_ABS/scripts/\""
echo "  cd $TARGET_ABS && bash scripts/opensource-check.sh"
