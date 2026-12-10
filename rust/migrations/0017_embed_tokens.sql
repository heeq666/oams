-- 嵌入启动令牌：一次性、短期、绑定系统与成员。
-- 只存摘要，原文只经 postMessage 交给 iframe，不进日志。
CREATE TABLE IF NOT EXISTS oams.embed_tokens (
    token_hash   text PRIMARY KEY,
    system_id    uuid NOT NULL REFERENCES oams.systems (system_id) ON DELETE CASCADE,
    member_id    uuid NOT NULL REFERENCES oams.workforce_members (member_id) ON DELETE CASCADE,
    interface_id uuid REFERENCES oams.interfaces (interface_id) ON DELETE SET NULL,
    org_unit_id  uuid REFERENCES oams.org_units (org_unit_id) ON DELETE SET NULL,
    expires_at   timestamptz NOT NULL,
    used_at      timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (token_hash ~ '^[0-9a-f]{64}$')
);

CREATE INDEX IF NOT EXISTS embed_tokens_expiry_idx ON oams.embed_tokens (expires_at);
