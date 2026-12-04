-- 普通账号登录：成员有自己的登录账号，不再要求工号。
-- 老数据把已有工号直接当作账号迁移过来，工号列保留给可选的 SSO 映射。
ALTER TABLE oams.workforce_members ADD COLUMN IF NOT EXISTS username text;

UPDATE oams.workforce_members
   SET username = employee_code
 WHERE username IS NULL AND employee_code IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS workforce_members_username_lower_key
    ON oams.workforce_members (lower(username))
    WHERE username IS NOT NULL;
