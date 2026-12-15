-- 保存筛选视图与会议视图：每个成员自己的一套页面入口。
CREATE TABLE IF NOT EXISTS oams.saved_views (
    view_id      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    member_id    uuid NOT NULL REFERENCES oams.workforce_members (member_id) ON DELETE CASCADE,
    interface_id uuid NOT NULL REFERENCES oams.interfaces (interface_id) ON DELETE CASCADE,
    name         text NOT NULL,
    query        text NOT NULL DEFAULT '',
    kind         text NOT NULL DEFAULT 'filter',
    created_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (kind IN ('filter', 'meeting')),
    CHECK (btrim(name) <> '' AND char_length(name) <= 60)
);

CREATE INDEX IF NOT EXISTS saved_views_member_page_idx ON oams.saved_views (member_id, interface_id, created_at DESC);
