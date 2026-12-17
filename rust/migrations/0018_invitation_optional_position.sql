-- 邀请不再强制绑定岗位：小团队可以先邀请成员加入，之后再安排岗位或按成员授权。
-- 指定了岗位的邀请仍按原口径在加入时占用该岗位；未指定岗位时 position_id 为 NULL。
ALTER TABLE oams.member_invitations ALTER COLUMN position_id DROP NOT NULL;
