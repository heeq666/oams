-- 外部组织与人员目录同步：通用能力，不绑定具体客户。幂等，可重复执行。

ALTER TABLE oams.workforce_members
    ADD COLUMN IF NOT EXISTS external_job_title text;

CREATE TABLE IF NOT EXISTS oams.directory_sync_sources (
    source_id        uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    provider_id      uuid NOT NULL UNIQUE REFERENCES oams.identity_providers (provider_id) ON DELETE CASCADE,
    name             text NOT NULL,
    base_url         text NOT NULL,
    token_ciphertext text NOT NULL,
    root_org_unit_id uuid REFERENCES oams.org_units (org_unit_id) ON DELETE SET NULL,
    interval_minutes integer NOT NULL DEFAULT 15,
    enabled          boolean NOT NULL DEFAULT true,
    cursor           text,
    title_aliases    jsonb NOT NULL DEFAULT '{}'::jsonb,
    observed_titles  jsonb NOT NULL DEFAULT '{}'::jsonb,
    last_status      text NOT NULL DEFAULT 'never',
    last_error       text,
    last_attempt_at  timestamptz,
    last_sync_at     timestamptz,
    last_summary     jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_by       uuid REFERENCES oams.workforce_members (member_id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT directory_sync_sources_interval_check CHECK (interval_minutes BETWEEN 1 AND 1440),
    CONSTRAINT directory_sync_sources_status_check CHECK (last_status IN ('never', 'running', 'ok', 'error'))
);

CREATE TABLE IF NOT EXISTS oams.directory_sync_runs (
    run_id       uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    source_id    uuid NOT NULL REFERENCES oams.directory_sync_sources (source_id) ON DELETE CASCADE,
    started_at   timestamptz NOT NULL DEFAULT now(),
    finished_at  timestamptz,
    status       text NOT NULL DEFAULT 'running',
    mode         text,
    summary      jsonb NOT NULL DEFAULT '{}'::jsonb,
    error        text,
    CONSTRAINT directory_sync_runs_status_check CHECK (status IN ('running', 'ok', 'error'))
);

CREATE INDEX IF NOT EXISTS directory_sync_runs_source_idx
    ON oams.directory_sync_runs (source_id, started_at DESC);

CREATE TABLE IF NOT EXISTS oams.directory_sync_positions (
    source_id       uuid NOT NULL REFERENCES oams.directory_sync_sources (source_id) ON DELETE CASCADE,
    org_unit_id     uuid NOT NULL REFERENCES oams.org_units (org_unit_id) ON DELETE RESTRICT,
    canonical_title text NOT NULL,
    position_id     uuid NOT NULL UNIQUE REFERENCES oams.positions (position_id) ON DELETE RESTRICT,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (source_id, org_unit_id, canonical_title)
);
