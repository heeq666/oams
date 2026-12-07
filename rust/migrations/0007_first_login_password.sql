-- 首次登录必须设置自己的密码：初始化管理员带一个只显示一次的初始密码。
ALTER TABLE oams.workforce_members
    ADD COLUMN IF NOT EXISTS must_change_password boolean NOT NULL DEFAULT false;
