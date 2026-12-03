-- 团队邀请：管理员按岗位生成一次性邀请码/链接，受邀人自己填工号、姓名和密码加入。
-- 只存邀请码摘要；链接只在生成时显示一次。
CREATE TABLE IF NOT EXISTS oams.member_invitations (
    invitation_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code_digest   bytea NOT NULL UNIQUE,
    position_id   uuid NOT NULL,
    note          text,
    expires_at    timestamptz NOT NULL,
    used_at       timestamptz,
    used_by       uuid,
    revoked_at    timestamptz,
    created_by    uuid,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS member_invitations_open_idx
    ON oams.member_invitations (expires_at)
    WHERE used_at IS NULL AND revoked_at IS NULL;
