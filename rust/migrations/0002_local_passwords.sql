-- 本地账号密码：没有接 SSO 的组织用「工号 + 密码」登录。
-- 只存 Argon2id 摘要，不存明文；密码修改时间用于审计与排查。
ALTER TABLE oams.workforce_members ADD COLUMN IF NOT EXISTS password_hash text;
ALTER TABLE oams.workforce_members ADD COLUMN IF NOT EXISTS password_updated_at timestamptz;
