# Windows PostgreSQL deployment runbook

Status: preparation only. The commands below have not been run on the server. The known host is available through the local SSH alias `win`; PostgreSQL 16 runs from `D:\pgdata` on port `5433`. Keep the OAMS database separate from every existing product database.

> **命名与角色现状（2026-11-01）**：库名与 schema 的目标名都是 `oams`；下面「Database and roles」按目标名写。「Verified run」两节是 2026-10-09/10 的实测记录，保留当时使用的库名与角色名——那是真跑过的东西，倒回去改等于改写记录。双角色（`workhub_migrator` / `workhub_runtime`）已定本轮移除、合并成单角色；代码删完后再统一改写本文件，在那之前双角色这条路径仍然可用。

## Database and roles

Have the PostgreSQL administrator create a dedicated database and separate migration/runtime roles. Use the organization's approved secret manager to set passwords; do not put passwords in command history or this repository.

```sql
CREATE ROLE workhub_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE;
CREATE ROLE workhub_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT;
CREATE DATABASE oams OWNER workhub_migrator;
GRANT CONNECT ON DATABASE oams TO workhub_runtime;
```

Connect to `oams` as `workhub_migrator`, apply the migration, then grant only runtime access:

```sql
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA oams TO workhub_runtime;
GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA oams TO workhub_runtime;
REVOKE UPDATE, DELETE ON oams.workforce_audit_events FROM workhub_runtime;
ALTER DEFAULT PRIVILEGES FOR ROLE workhub_migrator IN SCHEMA oams
  GRANT SELECT, INSERT, UPDATE ON TABLES TO workhub_runtime;
```

The migration uses `pgcrypto` and `btree_gist`. If extension creation is restricted by the PostgreSQL installation, the DBA should install them into the `oams` schema before applying the migration. The application role must not own the schema, create objects, or delete audit history.

Before starting the API, check the Windows firewall and PostgreSQL `pg_hba.conf`. PostgreSQL currently listens on `0.0.0.0:5433`; this means it binds every IPv4 interface, and network reachability depends on firewall and host policy. The API should connect over loopback. Keep port 5433 limited to approved administration/application hosts and never forward it through the public edge.

## Install and start the service

1. Copy a tagged source release to a dedicated directory such as `D:\oams\app`. The directory name is arbitrary; the rest of this runbook assumes `D:\oams`.
2. Install Python 3.11 or newer and create a virtual environment; install the project with `pip install --no-build-isolation -e .`. The editable install matters: a non-editable `pip install .` copies the package into `site-packages`, so every later source update has to be reinstalled before it takes effect.
3. Set `OAMS_BIND_HOST=127.0.0.1` and `OAMS_BIND_PORT=8000` through the approved service configuration mechanism.
4. Temporarily set `OAMS_DATABASE_URL` for `workhub_migrator` through the approved secret/configuration mechanism and run `oams db init`. Then set `OAMS_DATABASE_URL` to `workhub_runtime` before bootstrapping or starting the service.
5. Run `oams bootstrap-admin` **once**, while `OAMS_DATABASE_URL` points at `workhub_migrator`; record its member ID securely. Bootstrap creates the company org unit, the administrator member, the administrator position and its grants, so it is an operator action rather than something the service can do to itself. The command refuses to run a second time while an all-scope administrator grant exists. Use `oams issue-token --member-id ...` only for controlled initial administration until the independent account center is integrated. Treat the printed token as a password and deliver/store it through an approved secret channel.
6. Run `oams serve` under a dedicated low-privilege Windows service account and service manager. Put HTTPS termination and the account-center callback endpoint behind the approved reverse proxy when identity integration is implemented.
7. Verify `/health/live` and `/health/ready`, then perform a backup and restore rehearsal before loading real personnel data.

Do not expose PostgreSQL or the API directly to the public internet. The account-center callback, TLS certificate, Windows service wrapper, firewall rules, database backup schedule, and recovery owner still need configuration and review.

## Verified run (2026-10-09)

This runbook was executed end to end for the first time on 2026-10-09. `status: preparation only` above is now stale; the database half of this document is proven. What is still unproven is listed at the end of this section.

Environment as measured:

- Host: a Windows workstation on the office LAN (hostname and IP withheld), Windows build 26200
- PostgreSQL **16.14**, service `postgresql-x64-16`, data directory `D:\pgdata`, port `5433`
- The instance is shared with the product-center application, which has live connections. A separate database is a hard requirement, not a preference.
- Python **3.14.6** at `C:\Python314`

Path that worked, in order:

1. `psql -f db/deploy/01_create_database.sql` as the superuser
2. set both role passwords
3. `psql -f db/deploy/02_prepare_schema.sql` as the superuser (**before** migrating)
4. `oams db init` as `workhub_migrator`
5. `psql -f db/deploy/03_grant_runtime.sql` as `workhub_migrator` (after migrating)
6. point `.env` at `workhub_runtime`, run `oams serve`, confirm `/health/ready` reports `"database":"connected"`

Obstacles hit during the run, each of which cost real time:

- `pg_hba.conf` permits only `127.0.0.1/32` and `::1/128`. **The database cannot be reached from a developer machine.** Every database step must run on the server itself, and the API must connect over loopback.
- `psql` and `pg_ctl` are not on PATH. Use `C:\Program Files\PostgreSQL\16\bin\`.
- `pgcrypto` and `btree_gist` are not trusted extensions, so `workhub_migrator` cannot create them. Step 02 installs them as the superuser; the migration's `IF NOT EXISTS` then skips them.
- `pypi.org` fails with an SSL handshake timeout from this host. Use the Aliyun or Tsinghua mirror. Build isolation also fails to fetch `setuptools`, so install `setuptools` and `wheel` first and then install the project with `--no-build-isolation`.
- In `cmd`, `set VAR=value & command` swallows the space before `&` into the value, which silently corrupts passwords and produces a bare "password authentication failed". Always write `set "VAR=value"`.
- Running `psql "postgresql://<user>:<password>@<host>/<db>"` over SSH hangs. Use `-h 127.0.0.1 -U <user> -d <db>` together with `PGPASSWORD`.
- If the `postgres` password is unknown, the least invasive workaround is to insert `host all postgres 127.0.0.1/32 trust` as the first line of `pg_hba.conf`, run `pg_ctl reload -D D:\pgdata` (a reload does not disconnect existing sessions), finish the work, then restore the backed-up file and reload again. Note this narrows the exemption to a single role rather than `all all`.

Still not done after this run: there is no first administrator yet; the Windows service wrapper, backup and restore rehearsal, account-center callback, and TLS are all untouched.

## First administrator (2026-10-10)

`bootstrap-admin` and the administrator's first real authentication are now proven end to end.

1. As `workhub_migrator`: `oams bootstrap-admin --name <name> --employee-code <code> --org-code <code> --org-name <name>` → creates one `company` org unit, one active member, one "System Administrator" position (`SYSADMIN`), one primary assignment, 14 permission grants, and one `system.bootstrapped` audit event. It prints the three IDs.
2. As `workhub_migrator`: `oams issue-token --member-id <member_id>` → prints a bearer token and its expiry (`session_ttl_hours`, default 8).
3. As `workhub_runtime`: start `oams serve` and call the endpoints with the token.

Measured result: `/v1/me`, `/v1/org-units`, `/v1/members`, `/v1/positions`, `/v1/audit-events` all return 200; the same request without a token returns 401 `Bearer session required`. A second `bootstrap-admin` attempt is refused with "An all-scope administrator grant already exists".

Bug found and fixed while issuing the first token: `issue_session` wrote `jsonb_build_object('provider', %s)`, which psycopg rejects with `IndeterminateDatatype` because the parameter type cannot be inferred. Construct the JSON in Python (`Jsonb({"provider": provider})`) instead. Any future SQL that builds jsonb from a bound parameter needs either an explicit cast or a `Jsonb` wrapper.

Also switched the deployment from `pip install .` to `pip install --no-deps --no-build-isolation -e .`, verified because the package import resolved to `D:\oams\app\app\oams\__init__.py` afterwards. Source files can now be updated in place.

Still not done: the Windows service wrapper, backup and restore rehearsal, account-center callback, and TLS. The service has been started only from an ad-hoc shell, never under a service manager.
