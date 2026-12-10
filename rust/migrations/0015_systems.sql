-- 系统托管：系统、不可变版本、按部门的安装。
-- 页面仍是 oams.interfaces，记录仍是部门的条目；这里只加“安装单元”这一层。
CREATE TABLE IF NOT EXISTS oams.systems (
    system_id    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    system_key   text NOT NULL UNIQUE,
    name         text NOT NULL,
    vendor       text NOT NULL DEFAULT '',
    description  text NOT NULL DEFAULT '',
    status       text NOT NULL DEFAULT 'active',
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (system_key ~ '^[a-z][a-z0-9-]{1,39}$'),
    CHECK (btrim(name) <> '' AND char_length(name) <= 60),
    CHECK (status IN ('active', 'suspended', 'archived'))
);

CREATE TABLE IF NOT EXISTS oams.system_versions (
    system_version_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    system_id         uuid NOT NULL REFERENCES oams.systems (system_id) ON DELETE CASCADE,
    version           text NOT NULL,
    manifest          jsonb NOT NULL,
    manifest_sha256   text NOT NULL,
    created_at        timestamptz NOT NULL DEFAULT now(),
    UNIQUE (system_id, version),
    CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$')
);

CREATE TABLE IF NOT EXISTS oams.system_installations (
    installation_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    system_id       uuid NOT NULL REFERENCES oams.systems (system_id) ON DELETE CASCADE,
    org_unit_id     uuid NOT NULL REFERENCES oams.org_units (org_unit_id),
    status          text NOT NULL DEFAULT 'active',
    installed_at    timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    UNIQUE (system_id, org_unit_id),
    CHECK (status IN ('active', 'suspended', 'removed'))
);

CREATE INDEX IF NOT EXISTS system_installations_org_idx
    ON oams.system_installations (org_unit_id, status);
