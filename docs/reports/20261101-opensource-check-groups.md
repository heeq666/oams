# 开源前自检：两组分类 + 词表外置（2026-11-01）

## 结论

`scripts/opensource-check.sh` 已按「现行文件 / `docs/reports/` 历史」两组分别报数，口径写进
输出首行：**仓库重写后必须全部 0；原始工作区只要求现行文件组为 0**。

真名（客户名、用户名、真主机名）已从仓库里全部移出，改由**本机私有规则**提供，脚本只留形状：

- 私有规则路径（按顺序取第一个存在的）：`$WORKHUB_OPENSOURCE_RULES` → `tmp/opensource-rules.txt`
  → `.artifacts/opensource-rules.txt`；必须被 git 忽略，否则脚本 exit 2。
- `scripts/opensource-redact.txt` 现在只有通用规则（连接串口令、`POSTGRES_PASSWORD`、RFC1918 地址），
  一个真名都没有。

## 原始工作区当前数字

```
分组合计：现行文件 20 处（必须 0）· docs/reports/ 历史 77 处（重写后必须 0）
```

现行文件 20 处全部不在我的写区（`tests/`、`scripts/`、`data/` 已是 0）：

| 组 | 处数 | 位置 | 归属 |
| --- | --- | --- | --- |
| 口令/凭据 | 8 | `docs/runbooks/local-trial.md:11,12,27,30,45,65,141`、`docs/runbooks/windows-server-deployment.md:70` | 文档（runbook 里写着演示库/开发库的真口令） |
| 内网地址/主机 | 6 | `.env.example:9`、`app/workhub/datacenter.py:390`、`docs/runbooks/product-hub-data-access.md:10`、`product-hub-mcp-setup-journey.md:14`、`windows-server-deployment.md:49`、`integrations/dsh-product-hub-mcp/cordis.patch.yml:10` | 文档 / 后端 / 集成 |
| 客户名/真主机 | 6 | `AGENTS.md:40`、`CLA.md:5`、`LICENSE:1`、`README.md:3`、`README.md:115`、`docs/runbooks/windows-server-deployment.md:49` | 文档 / 负责人 |
| 大文件 | 3 | `assets/screenshots/2026-10-26-tokens/board-1024.png`、`board-768.png`、`docs/prototypes/glass-board.png` | 已由重写脚本移出，重写后为 0 |

我的写区（`tests/`、`scripts/`、`data/`）三项都是 0：`data/*.json` 六个样本逐个 PASS，
`tests/`、`scripts/` 无凭据无内网地址无真名。

## 改了什么

1. `scripts/opensource-check.sh`
   - 新增 `report_groups()`：每个命中项拆「现行文件」与 `docs/reports/` 历史两组，各自计数、
     各自列文件，末行给分组合计。
   - 第 5 项拆成 5a（`data/*.json` 逐文件）与 5b（全仓跟踪文件两组）。
   - 词表不再写在脚本里，改读本机私有规则；没有私有规则时第 5 项报 SKIP（不算 FAIL）。
   - 凭据判定收紧到「真口令」：占位值（`change-me` / `***` / `${…}` / `<…>` / `xxx` / `pw` /
     `workhub_test_pw`）不算；命中只打印 `文件:行`，**不打印值**。
   - 内网判定去掉固定端口：`127.0.0.1:55433 / :55460` 是本机开发端口，只提示不拦（真风险是
     跟它们一起出现的口令，由第 3 项管）。
   - 工具文件三件（`check.sh`、`redact.txt`、`rewrite.sh`）互相排除，避免自命中。
2. `scripts/opensource-redact.txt`：删掉 5 行真名规则与注释，只留 8 条通用规则。
3. `scripts/opensource-rewrite.sh`
   - 运行时把「通用规则 + 本机私有规则」拼成临时文件交给 `--replace-text`；私有规则缺失直接
     exit 4，未被忽略 exit 2。
   - 删路径从 `assets/brand/nicebad-2026` 改成整目录 `assets/brand`（脚本里不再出现客户名）。
   - 核对段不再写死品牌词/主机名/用户名，改从私有规则派生匹配式。
4. 口令外置（三处都在我的写区）：
   - `tests/conftest.py`：`DEFAULT_DATABASE_URL` 改成占位口令；新增 `_url_from_dotenv()`，本机
     `.env`（已被忽略）里的 `WORKHUB_DATABASE_URL` 顶上来，所以本机跑仍是真库。
   - `scripts/test-all.sh`：环境变量 → 本机 `.env` → 占位串（占位串连不上时按无库跳过）。
   - `scripts/start-local-trial.sh`：环境变量 → `tmp/demo-db-url`（已忽略）→ 缺就报错退出，
     不再把演示库口令写死在仓库里。

## 三个坑（都是实测出来的，写进脚本注释了）

1. **规则文件不能有注释。** `git-filter-repo --replace-text` 不认 `#` 注释：任何不带 `==>` 的行
   都会被当成「裸字面量 → `***REMOVED***`」规则。我最初在规则文件里用单独一行 `#` 分节，结果
   重写后全仓每个 `#` 都被换成 `***REMOVED***`，`opensource-check.sh` 第一行 shebang 当场坏掉。
   现在两个规则文件都是纯规则行，说明文字放脚本里。
2. **规则会作用到规则文件自身。** 最初那条 `POSTGRES_PASSWORD` 规则的值部分是 `\S+`，它会连自己
   那行的 `==>` 后缀一起吃掉，把规则改残（重写后规则变成只有 `POSTGRES_PASSWORD=change-me`）。
   现在值部分改成 `(?![(\[<])\S+`，自命中变成幂等，规则文件原样保留；连接串那条把用户段收成
   `[A-Za-z0-9_.-]+`、口令段排除 `[`，同理（2026-11-01 补，见 `20261101-opensource-current-group.md` 第九节）。

3. **「描述形状」的文本会被当成泄漏。** 体检报告里写 `192.168.x.x`、`10./172.16-31.` 是在说
   「扫了哪些形状」，用宽松正则扫会一直红。内网判定现在与 `rewrite.sh` 一致改成严格四段
   （每段必须是数字），这类描述不再命中；真地址（`.env.example` 里那条）照样拦得住。
   同理补了一条通用连接串规则（`postgresql://<用户名>:<非占位口令>@` → 口令换成 `change-me`），
   这样 runbook 里 `psql "postgresql://user:…@host/db"` 这种示例在重写后也会被脱敏。

## 验收

| 项 | 命令 | 结果 |
| --- | --- | --- |
| 自检（原始工作区） | `bash scripts/opensource-check.sh; echo exit=$?` | exit=1；现行 20 / 历史 77，我的写区全 0 |
| 自检（重写后仓库） | 同上，在 `/tmp/wh-rewrite-verify` 里 | **exit=0**：现行 0 / 历史 0，七项全 PASS |
| 全量真库 | `PYTHONPATH=app .venv/bin/python -m pytest -q`（不设 `WORKHUB_DATABASE_URL`，走 `.env`） | **792 passed / 0 skipped**（207.28s） |
| 不连库 | 指向 `127.0.0.1:1` | **635 passed / 157 skipped** |
| 历史重写干跑 | `bash scripts/opensource-rewrite.sh /tmp/wh-rewrite-verify` | 提交数 180 → 180，`.git` 6.7M → 2.8M，HEAD 与全历史命中全 0，fsck OK |

重写后的仓库里跑自检是这套东西的真验收：**现行 0 / 历史 0 / exit 0**。原始工作区那 20 处
不是这套工具漏了，是那些文件还没改（归属见上表）。
