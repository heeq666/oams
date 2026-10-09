# Windows PostgreSQL deployment runbook

Status: preparation only. The commands below have not been run on the server. The known host is available through the local SSH alias `win`; PostgreSQL 16 runs from `D:\pgdata` on port `5433`. Keep the Workhub database separate from every existing product database.

## Database and roles

Have the PostgreSQL administrator create a dedicated database and separate migration/runtime roles. Use the organization's approved secret manager to set passwords; do not put passwords in command history or this repository.

```sql
CREATE ROLE workhub_migrator LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE;
CREATE ROLE workhub_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT;
CREATE DATABASE workhub OWNER workhub_migrator;
GRANT CONNECT ON DATABASE workhub TO workhub_runtime;
```

Connect to `workhub` as `workhub_migrator`, apply the migration, then grant only runtime access:

```sql
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA workhub TO workhub_runtime;
GRANT SELECT, INSERT, UPDATE ON ALL TABLES IN SCHEMA workhub TO workhub_runtime;
REVOKE UPDATE, DELETE ON workhub.workforce_audit_events FROM workhub_runtime;
ALTER DEFAULT PRIVILEGES FOR ROLE workhub_migrator IN SCHEMA workhub
  GRANT SELECT, INSERT, UPDATE ON TABLES TO workhub_runtime;
```

The migration uses `pgcrypto` and `btree_gist`. If extension creation is restricted by the PostgreSQL installation, the DBA should install them into the `workhub` schema before applying the migration. The application role must not own the schema, create objects, or delete audit history.

Before starting the API, check the Windows firewall and PostgreSQL `pg_hba.conf`. PostgreSQL currently listens on `0.0.0.0:5433`; this means it binds every IPv4 interface, and network reachability depends on firewall and host policy. The API should connect over loopback. Keep port 5433 limited to approved administration/application hosts and never forward it through the public edge.

## Install and start the service

1. Copy a tagged source release to a dedicated directory such as `D:\CompanyWorkhub\app`.
2. Install Python 3.11 or newer and create a virtual environment; install the project with `pip install .`.
3. Set `WORKHUB_BIND_HOST=127.0.0.1` and `WORKHUB_BIND_PORT=8000` through the approved service configuration mechanism.
4. Temporarily set `WORKHUB_DATABASE_URL` for `workhub_migrator` through the approved secret/configuration mechanism and run `workhub migrate`. Then set `WORKHUB_DATABASE_URL` to `workhub_runtime` before bootstrapping or starting the service.
5. Run `workhub bootstrap-admin` once using the runtime account; record its member ID securely. Use `workhub issue-token --member-id ...` only for controlled initial administration until the enterprise OAuth callback is implemented. Treat the printed token as a password and deliver/store it through an approved secret channel.
6. Run `workhub serve` under a dedicated low-privilege Windows service account and service manager. Put HTTPS termination and the OAuth callback host behind the approved reverse proxy when identity integration is implemented.
7. Verify `/health/live` and `/health/ready`, then perform a backup and restore rehearsal before loading real personnel data.

Do not expose PostgreSQL or the API directly to the public internet. The OAuth callback, TLS certificate, Windows service wrapper, firewall rules, database backup schedule, and recovery owner still need configuration and review.
