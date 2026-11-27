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
# 超过阈值但已人工确认「就是该随源码发布的文件」，逐个列路径，不按目录放行。
# 只写源码单文件：二进制、媒体、打包产物一律不许进这张表——它们要么别跟踪，要么真的移出仓库。
# 现状：app/oams/web.py 是路由与页面渲染的主文件，2026-11-04 越过 200KB；
# 它该拆，但「该拆」不是「不该发布」，所以这里确认发布，拆分另记技术债。
# uv.lock 记录跨平台运行依赖的下载校验值，随源码发布。
BIG_FILE_OK="app/oams/web.py uv.lock"
HISTORY_PREFIX='docs/reports/'

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT" || { echo "进不去仓库根目录：$ROOT"; exit 2; }

# 历史组从哪儿读：默认是仓内的 docs/reports/。发布时那个目录会被整体剥出公开仓，
# 届时把它指到仓外的一份副本（OAMS_HISTORY_DIR=/path/to/reports）即可——
# 三组口径、分组方式都不动，改的只是「从哪儿读」。路径不存在时照旧记未验。
HISTORY_DIR="${OAMS_HISTORY_DIR:-$HISTORY_PREFIX}"
HISTORY_LABEL="${HISTORY_DIR%/}/"
HISTORY_IN_REPO=0
[ "$HISTORY_DIR" = "$HISTORY_PREFIX" ] && HISTORY_IN_REPO=1
case "$HISTORY_DIR" in
  /*) HISTORY_ROOT="$HISTORY_DIR" ;;
  *)  HISTORY_ROOT="$ROOT/${HISTORY_DIR%/}" ;;
esac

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
  # 内部发布手册：它本身就是**教怎么发版**的文档（含内部仓路径、发布删除清单），
  # 和上面三个自检/重写工具同性质——不随源码发布。2026-11-02 在 /tmp/oams-pub-v21
  # （公开仓快照）核过：该文件不在公开树里。只排这一个文件，不加目录级排除：
  # 同目录的 windows-server-deployment.md 也移出，但那是靠改写成占位、不靠排除。
  ':(exclude)docs/runbooks/opensource-publish.md'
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
[ -d "$HISTORY_ROOT" ] && history_present=1

# 仓里还有 git 历史时，第 9 节能扫「保留下来的部分」，历史组不算无从检查。
GIT_HISTORY=0
if git rev-parse --verify -q HEAD >/dev/null 2>&1 && [ "$(git rev-list --all --count 2>/dev/null)" != "0" ]; then
  GIT_HISTORY=1
fi

# 仓外的历史目录不在 git 索引里，`git grep -- .` 扫不到它；单独扫一遍，
# 输出格式与 git grep 一致（路径:行:内容），后面的分组与脱敏照用。
history_grep() {
  [ "$history_present" -eq 1 ] || return 0
  [ "$HISTORY_IN_REPO" -eq 0 ] || return 0
  grep -rInE -- "$1" "$HISTORY_ROOT" 2>/dev/null | sed '/^$/d'
}

# 把命中按「现行文件 / docs/reports/ 历史」分两组报数。
# 用法：report_groups "口令/凭据" <<< "$hits"
#
# `docs/reports/` 是发布时整体剥出去的那一批（发布清单 §3）。剥离之后这个目录
# 不存在，历史组就一定 0 命中——**那不是「历史干净」，是「没有东西可查」**。
# 所以目录缺席时这一组记「未验」，并且绝不打 [PASS]：这个脚本最怕的就是把
# 「没检查」显示成「检查通过」。
report_groups() {
  local label="$1" his_extra="${2:-}" all cur his n_cur n_his
  all=$(cat)
  if [ "$HISTORY_IN_REPO" -eq 1 ]; then
    cur=$(printf '%s\n' "$all" | grep -v "^${HISTORY_PREFIX}" | sed '/^$/d')
    his=$(printf '%s\n' "$all" | grep "^${HISTORY_PREFIX}" | sed '/^$/d')
  else
    # 仓外：历史从外部目录扫，但仓库里可能仍留着 docs/reports/ 这一批文件，
    # 它们会被 git grep 扫到——那批发布时要剥掉，归历史，不算现行。
    cur=$(printf '%s\n' "$all" | grep -v "^${HISTORY_PREFIX}" | sed '/^$/d')
    his=$(printf '%s\n' "$his_extra" | sed '/^$/d')
  fi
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
    if [ "$HISTORY_IN_REPO" -eq 1 ]; then
      info "${label}：本仓无 ${HISTORY_LABEL} 历史组（已剥离，不判定）"
    else
      info "${label}：历史目录 ${HISTORY_ROOT} 不存在（不判定）"
    fi
  elif [ "$n_his" -eq 0 ]; then
    pass "${label}：${HISTORY_LABEL} 历史 0 处"
  else
    fail "${label}：${HISTORY_LABEL} 历史 $n_his 处（仓库重写后必须 0；原始工作区不要求）"
    printf '%s\n' "$his" | cut -d: -f1 | sort | uniq -c | sort -rn | head -8 |
      awk '{printf "         %3d 处  %s\n", $1, $2}'
  fi
}

printf '开源前自检：%s（HEAD %s）\n' "$ROOT" "$(git rev-parse --short HEAD 2>/dev/null || echo '-')"
printf '口径：仓库重写后必须全部 0；原始工作区只要求「现行文件」组为 0（%s 是历史记录，重写时脱敏）。\n' "$HISTORY_LABEL"
if [ "$HISTORY_IN_REPO" -eq 0 ]; then
  printf '历史目录：%s（仓外）\n' "$HISTORY_ROOT"
  if [ -d "$ROOT/$HISTORY_PREFIX" ]; then
    printf '注意：仓内 %s 仍在，本次不计入现行组（历史按外部目录算）\n' "$HISTORY_PREFIX"
  fi
fi
if [ -n "$LOCAL_RULES" ]; then
  printf '私有词表：%s（不进仓库）\n' "${LOCAL_RULES#"$ROOT"/}"
else
  printf '私有词表：未提供 —— 第 5 项将 SKIP（设 OAMS_OPENSOURCE_RULES 或放 tmp/opensource-rules.txt）\n'
fi
if [ "$history_present" -eq 0 ] && [ "$GIT_HISTORY" -eq 1 ]; then
  # 目录被剥离但仓库还有历史：第 9 节会扫「留下来的全部历史」，
  # 这里不再是「无法检查」，只是「这批文件已经不在仓里，没有内容可查」。
  info "${HISTORY_LABEL} 已剥离：该目录的历史不在仓内，改由第 9 节扫保留的历史"
fi
if [ "$history_present" -eq 0 ] && [ "$GIT_HISTORY" -eq 0 ]; then
  if [ "$HISTORY_IN_REPO" -eq 1 ]; then
    skip "本仓无 ${HISTORY_LABEL}（发布时已剥离）：历史组无法检查，记未验，不当通过"
  else
    skip "历史目录 ${HISTORY_ROOT} 不存在：历史组无法检查，记未验，不当通过"
  fi
fi

# ---------------------------------------------------------------------------
section "1. 跟踪的大文件（> 200KB，公开前逐个确认要不要随仓库发布）"
big_count=0
while IFS= read -r -d '' f; do
  [ -f "$f" ] || continue
  size=$(wc -c <"$f" | tr -d ' ')
  if [ "$size" -gt "$BIG_FILE_BYTES" ]; then
    case " $BIG_FILE_OK " in
      *" $f "*)
        info "$(printf '%6d KB' $((size / 1024)))  ${f}（已人工确认发布：源码单文件）"
        continue ;;
    esac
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
scrub_credentials() {
  perl -ne 'chomp; next if /(change[-_]?me|\*\*\*|(workhub|oams)_test_pw|<[^>]*>|\$\{[^}]*\}|example|xxx+|placeholder|:pw@|:pass@|=pw$)/i;
            my @p = split /:/; print "$p[0]:$p[1]\n" if @p >= 2;' |
  sort -u | sed '/^$/d'
}
cred_hits=$(printf '%s\n' "$cred_raw" | scrub_credentials)
report_groups "口令/凭据" "$(history_grep "$CRED_PATTERNS" | scrub_credentials)" <<< "$cred_hits"

# ---------------------------------------------------------------------------
section "4. 内网地址与真实主机（RFC1918 / .local）"
# 严格四段判（与 rewrite.sh 的核对一致）：报告里描述形状的 `192.168.x.x`、`10./172.16-31.`
# 不算命中——那些是在说「扫了哪些形状」，不是真地址。
HOST_PATTERNS='192\.168\.[0-9]{1,3}\.[0-9]{1,3}|(^|[^0-9.])10\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}|172\.(1[6-9]|2[0-9]|3[01])\.[0-9]{1,3}\.[0-9]{1,3}|[A-Za-z0-9-]\.local([^A-Za-z0-9/-]|$)'
# `.local` 那一支要放过占位主机名：报告里举例写 `example-user.local`、`example-host.local`
# 是在讲规则形状（跟上面 `192.168.x.x` 同一类），不是真主机。占位词只有 example- 这一族，
# 真主机名（含本机账户名那种）照旧命中。
# 注意按**命中片段**放过，不能整行放过——同一行里既有占位主机又有真主机时，整行放过会漏。
scrub_hosts() {
  while IFS= read -r line; do
    if printf '%s' "$line" | sed -E 's/example-(user|host|co)\.local//g' | grep -qE "$HOST_PATTERNS"; then
      printf '%s\n' "$line"
    fi
  done
}
host_raw=$(git grep -nIE "$HOST_PATTERNS" -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null | sed '/^$/d')
host_hits=$(printf '%s\n' "$host_raw" | scrub_hosts)
report_groups "内网地址/主机" "$(history_grep "$HOST_PATTERNS" | scrub_hosts)" <<< "$host_hits"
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
  report_groups "客户名/真主机" "$(history_grep "$names_pattern")" <<< "$name_hits"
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
# ---------------------------------------------------------------------------
# git 历史（提交信息 + 每个提交的文件内容）单独扫一遍。
# 为什么要这一段：docs/reports/ 剥离之后，历史组只剩「无目录可查」一条路，
# 直接 SKIP 等于把「历史干净吗」跳过去；而 --replace-text 只改文件内容、
# **不改提交信息**（2026-11-11 实测：文件全清，提交信息里仍有 5 处客户名、28 处旧目录名）。
# 用 python 判而不是 grep：规则里有否定前瞻、占位值口径也比一行正则复杂得多。

section "9. 全部历史（提交信息 + 各提交的文件内容）"
if [ "$GIT_HISTORY" -eq 0 ]; then
  skip "这个目录没有 git 历史（不是克隆或没有提交）：历史组无从检查"
else
  hist_report=$(NAMES_PATTERN="${names_pattern:-}" COMMITS="$(git rev-list --all --count)" \
    git log -p --all 2>/dev/null | python3 -c '
import os, re, sys
placeholder = re.compile(r"(change[-_]?me|\*\*\*|(workhub|oams)_test_pw|<[^>]*>|\$\{[^}]*\}|example|xxx+|placeholder|^pw$|^pass$)", re.I)
conn = re.compile(r"postgresql://([^:/@\s]+):([^@\s]+)@")
assign = re.compile(r"(?i)\b([a-z_]*password|_pw[a-z_]*)\s*=\s*[^\s\"\x27`]+")
key = re.compile(r"\bsk-[A-Za-z0-9_-]{16,}")
ip = re.compile(r"\b(?:192\.168|10|172\.(?:1[6-9]|2[0-9]|3[01]))\.\d{1,3}\.\d{1,3}\b")
local = re.compile(r"(?<!@)\b[A-Za-z0-9-]+\.local\b")
internal = re.compile(r"\b(company-workhub|oams-internal|oams-client-[a-z0-9-]+|/Volumes/[^/\s]+/aiworkspace)\b")
names = os.environ.get("NAMES_PATTERN") or ""
names_re = re.compile(names) if names else None
cat = {"口令/凭据": [], "内网地址/主机": [], "内部名/内部路径": [], "客户名/真主机": []}
for n, line in enumerate(sys.stdin, 1):
    for m in conn.finditer(line):
        if not placeholder.search(m.group(2)):
            cat["口令/凭据"].append(n)
    for m in assign.finditer(line):
        val = m.group(0).split("=", 1)[1].strip()
        if len(val) >= 6 and not placeholder.search(val):
            cat["口令/凭据"].append(n)
    if key.search(line):
        cat["口令/凭据"].append(n)
    if ip.search(line) or local.search(line):
        cat["内网地址/主机"].append(n)
    if internal.search(line):
        cat["内部名/内部路径"].append(n)
    if names_re and names_re.search(line):
        cat["客户名/真主机"].append(n)
total = sum(len(v) for v in cat.values())
print("TOTAL", total)
for name, hits in cat.items():
    print(name, len(hits), (str(hits[:6]).replace(" ", "") if hits else ""))
')
  hist_total=$(printf '%s\n' "$hist_report" | awk '/^TOTAL /{print $2}')
  if [ "${hist_total:-0}" -eq 0 ]; then
    pass "全部历史（$(git rev-list --all --count) 个提交）里没有口令、内网地址、内部路径、客户名"
  else
    fail "全部历史里有 ${hist_total} 行需要清掉（提交信息与文件内容都算）"
    printf '%s\n' "$hist_report" | awk 'NR>1 && $2+0>0 {printf "         %s：%s 行（行号 %s）\n", $1, $2, $3}'
  fi
  if [ -z "$names_pattern" ]; then
    info "没有私有词表：客户名/真主机这一组在历史里也没法判，只能算部分检查"
  fi
fi

section "8. 内部名 / 内部痕迹（旧目录名、内部仓与容器名、本机工作区路径）"
# 这一组以前**不存在**：旧版只扫「口令 / 内网主机 / 客户名」三类，内部名不在任何一类里。
# 于是 `company-workhub`（改名前的仓库目录名）在公开仓 docs/runbooks/local-trial.md 里躺了
# 一整天，七项全 PASS、一路报绿（2026-11-02 负责人盘点 /tmp/oams-pub-v21 时发现，位置
# docs/runbooks/local-trial.md:26）。漏掉一整类问题比某个数没归零严重得多，所以这里补的是
# 一类判据，不是把那个数字抹掉。
#
# 口径：内部名与本机绝对路径一样，不该出现在**任何**被跟踪的文件里。不按「发布清单」挑
# 文件——发布清单会变，靠排除目录把红变绿，等于把证据藏起来（AGENTS.md「开源验收一律全仓
# 0 命中，不排除任何目录」）。
#
# 只收「公开仓里出现就一定是错的」字面量，宁可少收，也不收会误伤的。**故意不收**的：
#   oams-pg         README:19 与 scripts/start-local-trial.sh 给用户抄的示例容器名，是产品口径
#   .local-backups/ .gitignore 与协作约定里的通用备份目录名，公开无害
#   heeq666         作者公开的 GitHub 号，署名不算外泄（见文件头）
#   wh-            模块层 CSS 类名前缀（`.wh-interface` / `.wh-meta`…），合法，扫它满屏误伤
#   :55433/:55460   本机开发端口，第 4 项已经按「只提示不拦」处理
# 已清掉的旧内部名（2026-11-02）：`workhub_migrator` / `workhub_runtime` / `workhub_test` /
# `workhub-mig-test`。做法是删掉废弃的双角色脚本 db/deploy/ 三个 .sql、把 db/verify/*.sql 换成
# `<测试容器>`/`<测试库>` 占位写法；同时摘掉 `workhub` 兼容入口别名（pyproject + cli.py）。
# 现在 app/ db/ scripts/ 里 `workhub` 0 命中。
# `workhub` 已收进 INTERNAL_PATTERN（2026-11-02，负责人定）：它就是改名前的仓名与旧命令名，
# 收进来是防有人把兼容别名/旧目录名再加回去。模式里写 `work[h]ub` 不是花招：历史组按
# `git log -p` 扫内容、排不掉文件，直接写 `workhub` 会把模式串自己命中，`[h]` 只挡自匹配，
# 对外面那 7 个字母照样匹配。
INTERNAL_PATTERN='company-workhub([^a-z0-9-]|$)|work[h]ub([^a-z0-9-]|$)|oams-client-[a-z0-9-]+|oams-live([^a-z0-9-]|$)|oams-internal([^a-z0-9-]|$)|/Volumes/[^/[:space:]]+/aiworkspace'
# 只打「文件:行」，不打印命中值（跟第 3 项同样的理由：位置足够定位，不必把内部名再抄一遍）。
internal_hits=$(git grep -nIE "$INTERNAL_PATTERN" -- . "${TOOL_EXCLUDES[@]}" 2>/dev/null |
                cut -d: -f1,2 | sort -u | sed '/^$/d')
internal_n=$(count_lines "$internal_hits")
# 计入分组合计，免得末尾出现「1 项 FAIL（现行文件 0 处）」这种自相矛盾的汇总。
cur_total=$((cur_total + internal_n))
if [ "$internal_n" -eq 0 ]; then
  pass "内部名 / 本机工作区路径：全仓 0 处（company-workhub、workhub、oams-client-*、oams-live、oams-internal、/Volumes/*/aiworkspace）"
else
  fail "内部名 / 本机工作区路径：全仓 $internal_n 处（必须 0；不排除任何目录）"
  printf '%s\n' "$internal_hits" | head -20 | sed 's/^/         /'
  [ "$internal_n" -gt 20 ] && info "…（共 $internal_n 处，只列前 20 个位置）"
fi
# 正向对照（每次改这一组都必须做，30 秒）：往任意被跟踪文件里塞一行 `company-workhub`
# 再跑本脚本，这一组必须 FAIL、退出码 1；`git checkout -- <那个文件>` 还原后必须 PASS。
# 不做对照的 0 是瞎的——2026-11-01 出过「脱敏规则把自检自己的正则改残，漏检口令却报 0/0」。
# 2026-11-02 实测（收入 workhub 那次）：往 docs/design/tokens.json 末尾塞一行 `workhub`
# → 本组 1 处、位置只打 docs/design/tokens.json:NN、整体 exit=1；git checkout 还原后 →
# 本组 0 处、整体 exit=2（历史组 SKIP：本仓已剥离 docs/reports/，属既有口径）。

# ---------------------------------------------------------------------------
# 汇总里也别把「没有历史可查」写成「历史 0 处」——那是同一个假绿，只是换了个位置。
if [ "$history_present" -eq 1 ]; then
  printf '\n分组合计：现行文件 %d 处（必须 0）· %s 历史 %d 处（重写后必须 0）\n' "$cur_total" "$HISTORY_LABEL" "$his_total"
else
  if [ "$HISTORY_IN_REPO" -eq 1 ]; then
    printf '\n分组合计：现行文件 %d 处（必须 0）· %s 历史未验（本仓已剥离该目录）\n' "$cur_total" "$HISTORY_LABEL"
  else
    printf '\n分组合计：现行文件 %d 处（必须 0）· %s 历史未验（历史目录不存在）\n' "$cur_total" "$HISTORY_LABEL"
  fi
fi
if [ "$fails" -gt 0 ]; then
  printf '结论：%d 项 FAIL（现行文件 %d 处；重写后历史也要归零）\n' "$fails" "$cur_total"
  exit 1
fi
# SKIP 不能算通过：缺私有词表时第 5 项根本没跑，打「全部通过」等于假绿。
# 用退出码 2 与「FAIL=1」区分：「未验」和「有泄漏」是两件事，别混。
if [ "$skips" -gt 0 ]; then
  if [ "$HISTORY_IN_REPO" -eq 1 ]; then
    skip_reason="缺私有词表，或本仓已剥离 ${HISTORY_PREFIX} 使历史组无从检查"
  else
    skip_reason="缺私有词表，或历史目录 ${HISTORY_ROOT} 不存在使历史组无从检查"
  fi
  printf '结论：未验 —— %d 项 SKIP（%s）。这不是通过。\n' "$skips" "$skip_reason"
  exit 2
fi
printf '结论：全部通过（可以进入开源发布流程）\n'
exit 0
