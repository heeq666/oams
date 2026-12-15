-- 定时提醒与周报：站内推送（底栏公告弹窗里的「提醒」）与运行记录。
CREATE TABLE IF NOT EXISTS oams.notifications (
    notification_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    member_id       uuid NOT NULL REFERENCES oams.workforce_members (member_id) ON DELETE CASCADE,
    kind            text NOT NULL DEFAULT 'reminder',
    title           text NOT NULL,
    body            text NOT NULL DEFAULT '',
    link            text,
    dedupe_key      text NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    read_at         timestamptz,
    UNIQUE (member_id, dedupe_key),
    CHECK (kind IN ('reminder', 'weekly'))
);

CREATE INDEX IF NOT EXISTS notifications_member_idx ON oams.notifications (member_id, created_at DESC);

CREATE TABLE IF NOT EXISTS oams.scheduled_jobs (
    job           text PRIMARY KEY,
    last_run_key  text NOT NULL,
    last_run_at   timestamptz NOT NULL DEFAULT now()
);
