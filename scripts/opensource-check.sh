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
# 口径（两档）：
#   仓库重写后跑 → 必须全部 0；
#   原始工作区跑 → 只要求「现行文件」组为 0。docs/reports/ 是当时的决策记录，按
#   AGENTS.md 不回头改，重写时由脱敏规则处理，所以它们单独成组、单独报数。
#
# 真名不放这里：客户名 / 用户名 / 真主机名写在本机私有规则里（不进仓库），本脚本
# 从那里读词表。私有规则路径（按顺序取第一个存在的）：
#   $OAMS_OPENSOURCE_RULES
#   tmp/opensource-rules.txt
#   .artifacts/opensource-rules.txt
# 没有私有规则时，第 5 项报 SKIP —— 所以整体结论记「未验」、退出码 2，**不当作通过**：
# 缺词表时打「全部通过」是假绿，最关键的一项根本没跑（2026-11-01 修，见 282 行附近）。
#
# 署名不算外泄（2026-11-01 定）：作者署名是**公开信息**，`LICENSE` / `CLA.md` /
# `README.md` / `LICENSING.md` 里的 `Copyright (c) 2026 <作者>` 不该被判成泄漏。
# 所以私有规则里对「本机账户名」**只写外泄形态**——本机绝对路径（`/Users/<名>/`）、
# Windows 路径、邮箱（`<名>@`）、`@<名>:`、`<名>:`、主机后缀（`<名>.local`）——
# **不写裸词**。裸词规则会把署名行一起判红，真问题就淹了；脚本发现私有规则里有裸词、
# 且该词出现在上面那几个署名文件里时，会打一行提醒。
#
# 两个名字别混：本机账户名（出现在路径/邮箱/主机名里的那个）要判，作者署名（GitHub 号）
# 不判。可署名是「账户名 + 数字后缀」，**前缀相同**，所以每种形态都带边界：路径靠 `/`、
# Windows 路径靠「后面不是字母数字」、邮箱/主机名靠 `@`/`:`/`.`——按边界匹配，不能拿前缀当组织名，
# 否则署名行会被判成泄漏，反过来写成裸词又会把账户名留在仓库里。

set -u

# ---- 阈值 ----
BIG_FILE_BYTES=204800   # 200KB
HISTORY_PREFIX='docs/reports/'

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT" || { echo "进不去仓库根目录：$ROOT"; exit 2; }

# ---- 本机私有规则（含真名，不进仓库）-------------------------------------
LOCAL_RULES=""
for candidate in "${OAMS_OPENSOURCE_RULES:-}" \
                 "$ROOT/tmp/opensource-rules.txt" \
                 "$ROOT/.artifacts/opensource-rules.txt"; do
  if [ -n "$candidate" ] && [ -f "$candidate" ]; then LOCAL_RULES="$candidate"; break; fi
done
if [ -n "$LOCAL_RULES" ] && ! git check-ignore -q -- "$LOCAL_RULES" 2>/dev/null; then
  echo "拒绝执行：私有规则 $LOCAL_RULES 没有被 git 忽略，可能被提交。" >&2
  echo "把它放进 tmp/ 或 .artifacts/，或在 .gitignore 里加一条。" >&2
  exit 2
fi

# 从私有规则取「真名 / 真主机名」匹配式：字面量取字面量，regex: 取正则本身。
names_pattern=""
bare_literals=""
if [ -n "$LOCAL_RULES" ]; then
  while IFS= read -r line; do
    case "$line" in ''|'#'*) continue ;; esac
    case "$line" in
      regex:*) body="${line#regex:}"; pattern="${body%%==>*}" ;;
      *)       pattern="${line%%==>*}"; bare_literals="${bare_literals}${pattern}"$'\n' ;;
    esac
    [ -n "$pattern" ] || continue
    if [ -z "$names_pattern" ]; then names_pattern="$pattern"; else names_pattern="$names_pattern|$pattern"; fi
  done < "$LOCAL_RULES"
fi

# 裸词规则的副作用：它会把「作者署名」也判成外泄（署名是公开信息，见文件头）。
# 只提醒、不算 FAIL——品牌名那种裸词是合理的，该不该收窄看它出现在哪儿。
if [ -n "$bare_literals" ]; then
  while IFS= read -r word; do
    [ -n "$word" ] || continue
    for signed in LICENSE CLA.md README.md LICENSING.md; do
      [ -f "$signed" ] || continue
      if grep -qF -- "$word" "$signed" 2>/dev/null; then
        printf '         提醒：私有规则里有裸词，且同一个词出现在 %s 的署名/版权段——若那是作者本人，应只写外泄形态（路径 / 邮箱 / 主机名）\n' "$signed"
        break
      fi
    done
  done <<< "$bare_literals"
fi

# 工具文件自己写着这些形状（正则、示例），扫自己必然命中 —— 排除。
TOOL_EXCLUDES=(
  ':(exclude)scripts/opensource-check.sh'
  ':(exclude)scripts/opensource-redact.txt'
  ':(exclude)scripts/opensource-rewrite.sh'
  # mailmap 写着历史作者邮箱（含 ``ui@oams.local``），那是要被改写的形状本身；
  # rewrite.sh 的 TOOL3 早就排除它，本条对齐，否则第 4 项把它判成内网主机。
  ':(exclude)scripts/opensource-mailmap.txt'
)

fails=0
skips=0
cur_total=0
his_total=0
section() { printf '\n%s\n' "$*"; }
pass()    { printf '  [PASS] %s\n' "$*"; }
fail()    { printf '  [FAIL] %s\n' "$*"; fails=$((fails + 1)); }
info()    { printf '         %s\n' "$*"; }
skip()    { printf '  [SKIP] %s\n' "$*"; skips=$((skips + 1)); }
count_lines() { if [ -z "${1:-}" ]; then echo 0; else printf '%s\n' "$1" | wc -l | tr -d ' '; fi; }

# 历史组能不能查，取决于目录在不在。缺席时整份报告记「未验」（退出码 2），
# 见 report_groups 的注释。
history_present=0
[ -d "$HISTORY_PREFIX" ] && history_present=1

# 把命中按「现行文件 / docs/reports/ 历史」分两组报数。
# 用法：report_groups "口令/凭据" <<< "$hits"
#
# `docs/reports/` 是发布时整体剥出去的那一批（发布清单 §3）。剥离之后这个目录
# 不存在，历史组就一定 0 命中——**那不是「历史干净」，是「没有东西可查」**。
# 所以目录缺席时这一组记「未验」，并且绝不打 [PASS]：这个脚本最怕的就是把
# 「没检查」显示成「检查通过」。
report_groups() {
  local label="$1" all cur his n_cur n_his
  all=$(cat)
  cur=$(printf '%s\n' "$all" | grep -v "^${HISTORY_PREFIX}" | sed '/^$/d')
  his=$(printf '%s\n' "$all" | grep "^${HISTORY_PREFIX}" | sed '/^$/d')
  n_cur=$(count_lines "$cur")
  n_his=$(count_lines "$his")
  cur_total=$((cur_total + n_cur))
  his_total=$((his_total + n_his))

  if [ "$n_cur" -eq 0 ]; then
    pass "${label}：现行文件 0 处"
  else
    fail "${label}：现行文件 $n_cur 处（必须 0）"
    printf '%s\n' "$cur" | cut -d: -f1 | sort | uniq -c | sort -rn | head -8 |
      awk '{printf "         %3d 处  %s\n", $1, $2}'
    printf '%s\n' "$cur" | cut -d: -f1,2 | head -10 | sed 's/^/         /'
    [ "$n_cur" -gt 10 ] && info "…（共 $n_cur 处，只列前 10 个位置）"
  fi

  if [ "$history_present" -eq 0 ]; then
    info "${label}：本仓无 ${HISTORY_PREFIX} 历史组（已剥离，不判定）"
  elif [ "$n_his" -eq 0 ]; then
    pass "${label}：docs/reports/ 历史 0 处"
  else
    fail "${label}：docs/reports/ 历史 $n_his 处（仓库重写后必须 0；原始工作区不要求）"
    printf '%s\n' "$his" | cut -d: -f1 | sort | uniq -c | sort -rn | head -8 |
      awk '{printf "         %3d 处  %s\n", $1, $2}'
  fi
}

printf '开源前自检：%s（HEAD %s）\n' "$ROOT" "$(git rev-parse --short HEAD 2>/dev/null || echo '-')"
printf '口径：仓库重写后必须全部 0；原始工作区只要求「现行文件」组为 0（docs/reports/ 是历史记录，重写时脱敏）。\n'
if [ -n "$LOCAL_RULES" ]; then
  printf '私有词表：%s（不进仓库）\n' "${LOCAL_RULES#"$ROOT"/}"
else
  printf '私有词表：未提供 —— 第 5 项将 SKIP（设 OAMS_OPENSOURCE_RULES 或放 tmp/opensource-rules.txt）\n'
fi
if [ "$history_present" -eq 0 ]; then
  skip "本仓无 ${HISTORY_PREFIX}（发布时已剥离）：历史组无法检查，记未验，不当通过"
fi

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
  brand_count=$(count_lines "$brand_files")
  fail "assets/brand/ 下有 $brand_count 个被跟踪的文件（不是我们的资产，公开前必须移除）"
  printf '%s\n' "$brand_files" | head -5 | sed 's/^/         /'
  [ "$brand_count" -gt 5 ] && info "…（共 $brand_count 个，只列前 5）"
fi

# ---------------------------------------------------------------------------
section "3. 口令 / 凭据（只报位置，不打印命中值）"
# 只认真口令：连接串里的口令段、赋给口令变量的字符串、像样的 API key。
# 占位值（change-me / *** / ${…} / <…> / xxx / (workhub|oams)_test_pw / user:pass@host）不算 —— 那些本就该写在文档里。
CRED_PATTERNS='postgresql://[^:/@[:space:]]+:[^@[:space:]]+@|(PASSWORD|password|_pw[a-z_]*)[[:space:]]*=[[:space:]]*[^[:space:]"'"'"']+|sk-[A-Za-z0-9_-]{16,}'
cred_raw=$(git grep -nIoE "$CRED_PATTERNS" -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null | sed '/^$/d')
# 命中值就地丢掉，只留「文件:行」——别把口令打到终端里。
# `:pass@` 与脱敏规则里的占位口径一致（`user:pass@host/db` 是通用示例，不是口令）。
cred_hits=$(printf '%s\n' "$cred_raw" |
  perl -ne 'chomp; next if /(change[-_]?me|\*\*\*|(workhub|oams)_test_pw|<[^>]*>|\$\{[^}]*\}|example|xxx+|placeholder|:pw@|:pass@|=pw$)/i;
            my @p = split /:/; print "$p[0]:$p[1]\n" if @p >= 2;' |
  sort -u | sed '/^$/d')
report_groups "口令/凭据" <<< "$cred_hits"

# ---------------------------------------------------------------------------
section "4. 内网地址与真实主机（RFC1918 / .local）"
# 严格四段判（与 rewrite.sh 的核对一致）：报告里描述形状的 `192.168.x.x`、`10./172.16-31.`
# 不算命中——那些是在说「扫了哪些形状」，不是真地址。
HOST_PATTERNS='192\.168\.[0-9]{1,3}\.[0-9]{1,3}|(^|[^0-9.])10\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}|172\.(1[6-9]|2[0-9]|3[01])\.[0-9]{1,3}\.[0-9]{1,3}|[A-Za-z0-9-]\.local([^A-Za-z0-9/-]|$)'
# `.local` 那一支要放过占位主机名：报告里举例写 `example-user.local`、`example-host.local`
# 是在讲规则形状（跟上面 `192.168.x.x` 同一类），不是真主机。占位词只有 example- 这一族，
# 真主机名（含本机账户名那种）照旧命中。
# 注意按**命中片段**放过，不能整行放过——同一行里既有占位主机又有真主机时，整行放过会漏。
host_hits=$(git grep -nIE "$HOST_PATTERNS" -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null | sed '/^$/d' \
  | while IFS= read -r line; do
      if printf '%s' "$line" | sed -E 's/example-(user|host|co)\.local//g' | grep -qE "$HOST_PATTERNS"; then
        printf '%s\n' "$line"
      fi
    done)
report_groups "内网地址/主机" <<< "$host_hits"
# 本机端口只提示不拦：127.0.0.1:55433 / :55460 是本地开发端口，写进手册合理；
# 真正的风险是跟它们一起出现的口令，那由第 3 项管。
local_ports=$(git grep -nIE -- ':55460|:55433' -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null | cut -d: -f1 | sort | uniq -c | sort -rn | head -5)
if [ -n "$local_ports" ]; then
  info "本机开发端口（只提示，不算 FAIL）："
  printf '%s\n' "$local_ports" | awk '{printf "         %3d 处  %s\n", $1, $2}'
fi

# ---------------------------------------------------------------------------
section "5. 客户名 / 真主机名 / 本机账户名外泄形态（词表来自本机私有规则，仓库里没有这些词）"
if [ -z "$names_pattern" ]; then
  skip "没有私有词表，跳过品牌词扫描"
else
  # 5a：样本数据逐个确认
  data_files=$(git ls-files -- 'data/*.json' | sed '/^$/d')
  if [ -z "$data_files" ]; then
    pass "没有 data/*.json"
  else
    while IFS= read -r f; do
      [ -f "$f" ] || continue
      if grep -qIE -- "$names_pattern" "$f" 2>/dev/null; then
        fail "$f 命中客户名/真主机（确认是虚构数据还是真实业务）"
      else
        pass "$f 未命中词表"
      fi
    done <<< "$data_files"
  fi
  # 5b：全仓跟踪文件，分两组
  name_hits=$(git grep -nIE "$names_pattern" -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null | sed '/^$/d')
  report_groups "客户名/真主机" <<< "$name_hits"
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
  fail "$(count_lines "$leaked") 个敏感目录下的文件被跟踪了"
  printf '%s\n' "$leaked" | head -5 | sed 's/^/         /'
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
# 汇总里也别把「没有历史可查」写成「历史 0 处」——那是同一个假绿，只是换了个位置。
if [ "$history_present" -eq 1 ]; then
  printf '\n分组合计：现行文件 %d 处（必须 0）· docs/reports/ 历史 %d 处（重写后必须 0）\n' "$cur_total" "$his_total"
else
  printf '\n分组合计：现行文件 %d 处（必须 0）· docs/reports/ 历史未验（本仓已剥离该目录）\n' "$cur_total"
fi
if [ "$fails" -gt 0 ]; then
  printf '结论：%d 项 FAIL（现行文件 %d 处；重写后历史也要归零）\n' "$fails" "$cur_total"
  exit 1
fi
# SKIP 不能算通过：缺私有词表时第 5 项根本没跑，打「全部通过」等于假绿。
# 用退出码 2 与「FAIL=1」区分：「未验」和「有泄漏」是两件事，别混。
if [ "$skips" -gt 0 ]; then
  printf '结论：未验 —— %d 项 SKIP（缺私有词表，或本仓已剥离 %s 使历史组无从检查）。这不是通过。\n' "$skips" "$HISTORY_PREFIX"
  exit 2
fi
printf '结论：全部通过（可以进入开源发布流程）\n'
exit 0
