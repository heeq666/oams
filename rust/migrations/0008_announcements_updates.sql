-- 站内更新公告：系统公告跟着 OAMS 版本走，公司公告由公司管理员发布。
CREATE TABLE IF NOT EXISTS oams.announcements (
    announcement_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    kind text NOT NULL CHECK (kind IN ('system', 'company')),
    version text,
    title text NOT NULL,
    body text NOT NULL,
    author_member_id uuid REFERENCES oams.workforce_members (member_id) ON DELETE SET NULL,
    published_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS announcements_kind_published
    ON oams.announcements (kind, published_at DESC);

-- 一个人看过哪些公告：只用来算未读数，不记录阅读时长。
CREATE TABLE IF NOT EXISTS oams.announcement_reads (
    member_id uuid NOT NULL REFERENCES oams.workforce_members (member_id) ON DELETE CASCADE,
    announcement_id uuid NOT NULL REFERENCES oams.announcements (announcement_id) ON DELETE CASCADE,
    read_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (member_id, announcement_id)
);

-- 每次站内更新一行：新进程启动后按 to_version 与运行版本对齐，把中断的标记为完成。
CREATE TABLE IF NOT EXISTS oams.system_updates (
    update_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    from_version text NOT NULL,
    to_version text NOT NULL,
    status text NOT NULL CHECK (status IN ('downloading', 'installing', 'restarting', 'done', 'failed')),
    message text,
    actor_member_id uuid REFERENCES oams.workforce_members (member_id) ON DELETE SET NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);

CREATE INDEX IF NOT EXISTS system_updates_recent
    ON oams.system_updates (started_at DESC);
