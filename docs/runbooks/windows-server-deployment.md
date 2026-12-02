# Windows PostgreSQL deployment runbook

Status: preparation only. The commands below have not been run on the server. The known host is available through the local SSH alias `win`; PostgreSQL 16 runs from `D:\pgdata` on port `5433`. Keep the OAMS database separate from every existing product database.

> **命名与角色（2026-11-01）**：库名与 schema 都叫 `oams`（演示库与开发库已在真机上改名，数据一条没动）。双角色方案已于 2026-11-01 移除，现在是单角色。下面「Verified run」两节是 2026-10-09/10 的实测记录，角色一律按职能称呼（建表角色 / 运行时角色）；当时的旧名字只留在 `docs/reports/`（该目录不随公开源码发布），不回改历史。

## Database and roles

建库只需一条命令，用**拥有这个数据库**的角色（或 DBA）执行：

```sh
oams db init        # 按 app/oams/schema.sql 建出整套对象；幂等，可重复执行
```

- `app/oams/schema.sql` 是**唯一一份** schema 定义，不再有增量建表文件。
- 现在只有单角色：`db init`、`bootstrap-admin`、`oams serve` 都读同一个 `OAMS_DATABASE_URL`，程序不再区分建表角色与运行时角色。
- `pgcrypto`、`btree_gist` 不是 trusted extension，普通账号建不了它们；让 DBA 用超级用户先装进 `oams` schema，`schema.sql` 里的 `IF NOT EXISTS` 会跳过。

> 历史：2026-11 之前是「建表角色建表 + 运行时角色运行」再加三步 `psql` 建库脚本（建库、装扩展、授运行时角色）。双角色已移除，那三个脚本也已删除（2026-11-02）；**新部署只有单角色：`oams db init` + `bootstrap-admin`**，不要照着历史记录去建两个角色。

Before starting the API, check the Windows firewall and PostgreSQL `pg_hba.conf`. PostgreSQL currently listens on `0.0.0.0:5433`; this means it binds every IPv4 interface, and network reachability depends on firewall and host policy. The API should connect over loopback. Keep port 5433 limited to approved administration/application hosts and never forward it through the public edge.

## Install and start the service

1. Copy a tagged source release to a dedicated directory such as `D:\oams\app`. The directory name is arbitrary; the rest of this runbook assumes `D:\oams`.
2. Install Python 3.11 or newer and create a virtual environment; install the project with `pip install --no-build-isolation -e .`. The editable install matters: a non-editable `pip install .` copies the package into `site-packages`, so every later source update has to be reinstalled before it takes effect.
3. Set `OAMS_BIND_HOST=127.0.0.1` and `OAMS_BIND_PORT=8000` through the approved service configuration mechanism.
4. Set `OAMS_DATABASE_URL` through the approved secret/configuration mechanism and run `oams db init`.
5. Run `oams bootstrap-admin` **once**; record its member ID securely. Bootstrap creates the company org unit, the administrator member, the administrator position and its grants, so it is an operator action rather than something the service can do to itself. The command refuses to run a second time while an all-scope administrator grant exists. Use `oams issue-token --member-id ...` only for controlled initial administration until the independent account center is integrated. Treat the printed token as a password and deliver/store it through an approved secret channel.
6. Run `oams serve` under a dedicated low-privilege Windows service account and service manager. Put HTTPS termination and the account-center callback endpoint behind the approved reverse proxy when identity integration is implemented.
7. Verify `/health/live` and `/health/ready`, then perform a backup and restore rehearsal before loading real personnel data.

Do not expose PostgreSQL or the API directly to the public internet. The account-center callback, TLS certificate, Windows service wrapper, firewall rules, database backup schedule, and recovery owner still need configuration and review.

## Rust 隔离演练

已在 Windows x64 和 PostgreSQL 16 上编译并运行 Rust 试验服务。演练从历史建表脚本创建独立库，验证升级、停机备份数据库与附件、恢复后 Rust 读取，以及停止 Rust 后 Python 继续读写。未改动试用站数据库、服务配置或反向代理。

在独立源码目录下，用安装了项目开发依赖的 Python 虚拟环境执行。`$legacySchema` 指向 UTF-8 编码的历史建表脚本，`$pgBin` 指向 PostgreSQL `bin` 目录：

```powershell
cargo build --locked --manifest-path rust/Cargo.toml
$env:PYTHONUTF8 = '1'
& .\verify-venv\Scripts\python.exe rust/tests/check_session.py $pgBin rust/target/debug/oams-server.exe $legacySchema
```

脚本使用临时数据目录和回环端口，不使用现有 PostgreSQL 实例。正式服务账户、试用站备份副本及跨 PostgreSQL 大版本恢复仍需单独演练。

## 部署演练（2026-12-02）

用试用站的**备份副本**做了三件事，线上库、线上服务配置和反向代理一处未改。

1. **备份副本**：在试用站主机上以建库属主导出 `oams_win_test`（`pg_dump -Fc`，0.2 MB，472 条目录项），同时复制附件目录。源库当时是 4 个部门、4 位成员、48 条授权、0 个页面、附件为空。
2. **低权限服务账户**：新建本地账户 `oams-svc`（非管理员、密码不过期），只给 `D:\oams\app` 读执行、`D:\oams\data` 修改、启动脚本只读；用 NSSM 注册 Windows 服务 `OAMSRustDeploy`（开机自启、崩溃自动重启、日志轮转），服务账户就是 `oams-svc`。
3. **副本上跑通**：在新 PostgreSQL 16 集群（端口 55474）恢复备份，Rust 发布版（7.9 MB）以运行时角色连上，验证了 `/health/ready`、登录页、会话进入 `/departments`、发布页渲染、提交一条记录并留下审计。随后用同一份备份恢复到 PostgreSQL **17.6**（端口 55475），同样跑通登录、读页、写记录，验证完即撤掉 PG17 实例与第二个服务。

服务账户与副本库现在仍在：`OAMSRustDeploy` 监听 `127.0.0.1:19090`，副本库任务 `OAMS-DeployDrill-Postgres` 监听 55474，备份在 `D:\oams-backup-drill\<时间戳>`。回退只需停掉这个服务，Python 的 `OAMS-Test-27aa070-Web` 与 `OAMS-Test-27aa070-Postgres` 从未改动。

**正式切换仍未做**，原因不是部署不通，而是功能未齐：审批预览里的数据模块、协作侧栏与通讯录、现有网页外壳还由 Python 提供；反向代理到 18947 的端口映射、TLS 与账户中心回调也要一并安排。切换应在一次变更窗口里完成，并保留上面的回退路径。

## Verified run (2026-10-09)

This runbook was executed end to end for the first time on 2026-10-09. `status: preparation only` above is now stale; the database half of this document is proven. What is still unproven is listed at the end of this section.

Environment as measured:

- Host: a Windows workstation on the office LAN (hostname and IP withheld), Windows build 26200
- PostgreSQL **16.14**, service `postgresql-x64-16`, data directory `D:\pgdata`, port `5433`
- The instance is shared with the product-center application, which has live connections. A separate database is a hard requirement, not a preference.
- Python **3.14.6** at `C:\Python314`

Path that worked, in order — a record of the dual-role era, not an instruction: the three `psql` scripts used then were deleted on 2026-11-02.

1. three `psql` scripts as the superuser: create the database, install `pgcrypto` / `btree_gist`, then grant the runtime role (脚本已删除，新部署不需要)
2. `oams db init` as the 建表角色
3. point `.env` at the 运行时角色, run `oams serve`, confirm `/health/ready` reports `"database":"connected"`

Obstacles hit during the run, each of which cost real time:

- `pg_hba.conf` permits only `127.0.0.1/32` and `::1/128`. **The database cannot be reached from a developer machine.** Every database step must run on the server itself, and the API must connect over loopback.
- `psql` and `pg_ctl` are not on PATH. Use `C:\Program Files\PostgreSQL\16\bin\`.
- `pgcrypto` and `btree_gist` are not trusted extensions, so a normal account cannot create them. 当时那版的第二步用超级用户装上它们，`schema.sql` 的 `IF NOT EXISTS` 会跳过。
- `pypi.org` fails with an SSL handshake timeout from this host. Use the Aliyun or Tsinghua mirror. Build isolation also fails to fetch `setuptools`, so install `setuptools` and `wheel` first and then install the project with `--no-build-isolation`.
- In `cmd`, `set VAR=value & command` swallows the space before `&` into the value, which silently corrupts passwords and produces a bare "password authentication failed". Always write `set "VAR=value"`.
- Running `psql "postgresql://<user>:<password>@<host>/<db>"` over SSH hangs. Use `-h 127.0.0.1 -U <user> -d <db>` together with `PGPASSWORD`.
- If the `postgres` password is unknown, the least invasive workaround is to insert `host all postgres 127.0.0.1/32 trust` as the first line of `pg_hba.conf`, run `pg_ctl reload -D D:\pgdata` (a reload does not disconnect existing sessions), finish the work, then restore the backed-up file and reload again. Note this narrows the exemption to a single role rather than `all all`.

Still not done after this run: there is no first administrator yet; the Windows service wrapper, backup and restore rehearsal, account-center callback, and TLS are all untouched.

## First administrator (2026-10-10)

`bootstrap-admin` and the administrator's first real authentication are now proven end to end.

1. As 建表角色: `oams bootstrap-admin --name <name> --employee-code <code> --org-code <code> --org-name <name>` → creates one `company` org unit, one active member, one "System Administrator" position (`SYSADMIN`), one primary assignment, 14 permission grants, and one `system.bootstrapped` audit event. It prints the three IDs.
2. As 建表角色: `oams issue-token --member-id <member_id>` → prints a bearer token and its expiry (`session_ttl_hours`, default 8).
3. As 运行时角色: start `oams serve` and call the endpoints with the token.

Measured result: `/v1/me`, `/v1/org-units`, `/v1/members`, `/v1/positions`, `/v1/audit-events` all return 200; the same request without a token returns 401 `Bearer session required`. A second `bootstrap-admin` attempt is refused with "An all-scope administrator grant already exists".

Bug found and fixed while issuing the first token: `issue_session` wrote `jsonb_build_object('provider', %s)`, which psycopg rejects with `IndeterminateDatatype` because the parameter type cannot be inferred. Construct the JSON in Python (`Jsonb({"provider": provider})`) instead. Any future SQL that builds jsonb from a bound parameter needs either an explicit cast or a `Jsonb` wrapper.

Also switched the deployment from `pip install .` to `pip install --no-deps --no-build-isolation -e .`, verified because the package import resolved to `D:\oams\app\app\oams\__init__.py` afterwards. Source files can now be updated in place.

Still not done: the Windows service wrapper, backup and restore rehearsal, account-center callback, and TLS. The service has been started only from an ad-hoc shell, never under a service manager.
