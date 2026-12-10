-- 系统运行实例：一个系统一份部署记录。
-- 不存密钥：环境变量写在数据目录下 600 权限的文件里，库里只记路径。
CREATE TABLE IF NOT EXISTS oams.system_deployments (
    deployment_id     uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    system_id         uuid NOT NULL UNIQUE REFERENCES oams.systems (system_id) ON DELETE CASCADE,
    system_version_id uuid NOT NULL REFERENCES oams.system_versions (system_version_id),
    status            text NOT NULL DEFAULT 'stopped',
    runtime_kind      text NOT NULL DEFAULT 'process',
    command           text NOT NULL,
    args              jsonb NOT NULL DEFAULT '[]'::jsonb,
    port              integer NOT NULL,
    release_dir       text NOT NULL,
    data_dir          text NOT NULL,
    log_path          text NOT NULL,
    env_path          text NOT NULL,
    pid               integer,
    last_error        text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now(),
    started_at        timestamptz,
    stopped_at        timestamptz,
    CHECK (status IN ('pending', 'running', 'stopped', 'failed')),
    CHECK (port BETWEEN 1 AND 65535)
);
