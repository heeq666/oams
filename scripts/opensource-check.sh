#!/usr/bin/env bash
# scripts/opensource-check.sh —— 开源前自检（只读，不改任何文件）
#
# 用法：bash scripts/opensource-check.sh; echo exit=$?
#   全部 PASS → 退出 0；任何一项 FAIL → 退出 1。
#
# 这个脚本只回答一个问题：**这棵树现在能不能公开**。所以它只看「会被发布出去的
# 东西」——被 git 跟踪的文件。本地有、但没被跟踪的（.venv/、.env、备份）不会被
# 发布，不在这里判（第 7 项会提醒它们有没有被误跟踪）。
#
# 判据按需改：品牌词表在下面，新增一家就往里加。

set -u

# ---- 词表：判「真实业务 / 品牌词」，按需增删 ----
# 命中即 FAIL：data/ 下的样本应当是虚构数据，出现真品牌就要人工确认。
BRAND_WORDS=(
  nicebad
  NICEBAD
  # 例：某某集团、某某服饰 …（真实客户/供应商名往这里加）
)

# ---- 阈值 ----
BIG_FILE_BYTES=204800   # 200KB

# 脚本自己就写着下面那些正则（口令、内网地址），扫自己必然命中 —— 把它排除掉，
# 否则每次跑都会多出两处「命中」，还得人工解释一遍。
SELF_EXCLUDE=':(exclude)scripts/opensource-check.sh'

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT" || { echo "进不去仓库根目录：$ROOT"; exit 2; }

fails=0
section() { printf '\n%s\n' "$*"; }
pass()    { printf '  [PASS] %s\n' "$*"; }
fail()    { printf '  [FAIL] %s\n' "$*"; fails=$((fails + 1)); }
info()    { printf '         %s\n' "$*"; }
bullets() { sed 's/^/         /'; }

printf '开源前自检：%s（HEAD %s）\n' "$ROOT" "$(git rev-parse --short HEAD 2>/dev/null || echo '-')"

# ---------------------------------------------------------------------------
section "1. 跟踪的大文件（> 200KB，公开前逐个确认要不要随仓库发布）"
big_count=0
while IFS= read -r -d '' f; do
  [ -f "$f" ] || continue
  size=$(wc -c <"$f" | tr -d ' ')
  if [ "$size" -gt "$BIG_FILE_BYTES" ]; then
    big_count=$((big_count + 1))
    info "$(printf '%6d KB' $((size / 1024)))  $f"
  fi
done < <(git ls-files -z)
if [ "$big_count" -eq 0 ]; then
  pass "没有被跟踪的文件超过 200KB"
else
  fail "$big_count 个被跟踪的文件超过 200KB（上面已列出，需人工确认）"
fi

# ---------------------------------------------------------------------------
section "2. 别家品牌资产（assets/brand/ 下被跟踪的文件一律 FAIL）"
brand_files=$(git ls-files -- 'assets/brand' | sed '/^$/d')
if [ -z "$brand_files" ]; then
  pass "assets/brand/ 下没有被跟踪的文件"
else
  brand_count=$(printf '%s\n' "$brand_files" | wc -l | tr -d ' ')
  fail "assets/brand/ 下有 $brand_count 个被跟踪的文件（不是我们的资产，公开前必须移除）"
  printf '%s\n' "$brand_files" | head -5 | bullets
  [ "$brand_count" -gt 5 ] && info "…（共 $brand_count 个，只列前 5）"
fi

# ---------------------------------------------------------------------------
section "3. 口令 / 凭据（只报位置，不打印命中值）"
CRED_PATTERNS='password=|_pw|postgresql://[^:/@[:space:]]+:[^@[:space:]]+@|sk-[A-Za-z0-9_-]{8,}|token='
cred_hits=$(git grep -nIE "$CRED_PATTERNS" -- . "$SELF_EXCLUDE" 2>/dev/null | sed '/^$/d')
if [ -z "$cred_hits" ]; then
  pass "被跟踪的文件里没有口令/凭据形态的字符串"
else
  cred_count=$(printf '%s\n' "$cred_hits" | wc -l | tr -d ' ')
  fail "$cred_count 处命中（下面只有文件与行号，值不打印）"
  printf '%s\n' "$cred_hits" | cut -d: -f1 | sort | uniq -c | sort -rn | head -10 |
    awk '{printf "         %3d 处  %s\n", $1, $2}'
  printf '%s\n' "$cred_hits" | cut -d: -f1,2 | head -12 | bullets
  [ "$cred_count" -gt 12 ] && info "…（共 $cred_count 处，只列前 12 个位置）"
fi

# ---------------------------------------------------------------------------
section "4. 内网地址与真实主机（192.168./10.x/.local/固定端口）"
HOST_PATTERNS='192\.168\.|(^|[^0-9.])10\.[0-9]+\.[0-9]+\.[0-9]+|\.local([^A-Za-z0-9-]|$)|:55460|:55433'
host_hits=$(git grep -nIE "$HOST_PATTERNS" -- . "$SELF_EXCLUDE" 2>/dev/null | sed '/^$/d')
if [ -z "$host_hits" ]; then
  pass "没有内网地址、真实主机名或固定端口"
else
  host_count=$(printf '%s\n' "$host_hits" | wc -l | tr -d ' ')
  fail "$host_count 处命中（内网地址/主机名/端口不该随开源代码发布）"
  printf '%s\n' "$host_hits" | cut -d: -f1 | sort | uniq -c | sort -rn | head -10 |
    awk '{printf "         %3d 处  %s\n", $1, $2}'
  printf '%s\n' "$host_hits" | cut -d: -f1,2 | head -12 | bullets
  [ "$host_count" -gt 12 ] && info "…（共 $host_count 处，只列前 12 个位置）"
fi

# ---------------------------------------------------------------------------
section "5. 样本数据（data/*.json 逐个确认有没有真实业务/品牌词）"
data_files=$(git ls-files -- 'data/*.json' | sed '/^$/d')
if [ -z "$data_files" ]; then
  pass "没有 data/*.json"
else
  while IFS= read -r f; do
    [ -f "$f" ] || continue
    hit=""
    for word in "${BRAND_WORDS[@]}"; do
      if grep -qIF -- "$word" "$f" 2>/dev/null; then hit="$hit $word"; fi
    done
    if [ -z "$hit" ]; then
      pass "$f 未命中品牌词表"
    else
      fail "$f 命中品牌词：${hit# }（确认是虚构数据还是真实业务）"
    fi
  done <<< "$data_files"
fi

# ---------------------------------------------------------------------------
section "6. 授权与出处（LICENSE / README 的作者版权段 / pyproject 的 license）"
if [ -f LICENSE ]; then
  pass "仓库根有 LICENSE"
else
  fail "仓库根没有 LICENSE"
fi

if [ -f README.md ]; then
  if grep -qIE '作者|版权|Copyright|©' README.md; then
    pass "README.md 有作者/版权段"
  else
    fail "README.md 没有作者/版权段"
  fi
else
  fail "仓库根没有 README.md"
fi

if [ -f pyproject.toml ]; then
  if grep -qE '^[[:space:]]*license[[:space:]]*=' pyproject.toml; then
    pass "pyproject.toml 有 license 字段"
  else
    fail "pyproject.toml 没有 license 字段"
  fi
else
  fail "仓库根没有 pyproject.toml"
fi

# ---------------------------------------------------------------------------
section "7. 敏感目录有没有被误跟踪（.local-backups/、.venv/、tmp/）"
leaked=$(git ls-files | grep -E '^(\.local-backups/|\.venv/|tmp/)' | sed '/^$/d')
if [ -z "$leaked" ]; then
  pass "敏感目录都没有被跟踪"
else
  leak_count=$(printf '%s\n' "$leaked" | wc -l | tr -d ' ')
  fail "$leak_count 个敏感目录下的文件被跟踪了"
  printf '%s\n' "$leaked" | head -5 | bullets
fi
# 只提醒，不算 FAIL：被忽略的目录不会发布，但忽略规则漏了迟早会误跟踪。
for entry in '.local-backups/' '.venv/' 'tmp/' '.env'; do
  if git check-ignore -q -- "$entry" 2>/dev/null; then
    info ".gitignore 覆盖了 $entry"
  else
    info "提醒：.gitignore 没有覆盖 $entry"
  fi
done

# ---------------------------------------------------------------------------
printf '\n'
if [ "$fails" -eq 0 ]; then
  printf '结论：全部通过（可以进入开源发布流程）\n'
  exit 0
fi
printf '结论：%d 项 FAIL（修完再跑一遍）\n' "$fails"
exit 1
