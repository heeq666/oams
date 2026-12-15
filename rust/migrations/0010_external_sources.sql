-- 外部只读数据源：管理员在工作台登记，页面只能引用。
CREATE TABLE IF NOT EXISTS oams.external_sources (
    name         text PRIMARY KEY,
    endpoint     text NOT NULL,
    tool         text NOT NULL,
    pages        text[] NOT NULL DEFAULT '{}',
    query_arg    text NOT NULL DEFAULT 'q',
    arguments    jsonb NOT NULL DEFAULT '{}'::jsonb,
    items_key    text NOT NULL DEFAULT 'items',
    title_key    text NOT NULL,
    identifier_key text NOT NULL,
    sections     jsonb NOT NULL DEFAULT '{}'::jsonb,
    status       text NOT NULL DEFAULT 'active',
    created_by   uuid REFERENCES oams.workforce_members (member_id),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (status IN ('active', 'disabled')),
    CHECK (btrim(endpoint) <> '' AND btrim(tool) <> ''),
    CHECK (btrim(title_key) <> '' AND btrim(identifier_key) <> '')
);
