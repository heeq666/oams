-- 「我的」启动台：每个成员一份常用入口的有序键清单。
-- 只存布局（入口键），不存名称、地址、图标或权限；每次渲染实时取目录与权限。
-- 没有记录的成员按固定默认规则预置；记录为空数组表示用户主动清空常用。
-- 幂等，可重复执行。
CREATE TABLE IF NOT EXISTS oams.member_launchpad_layouts (
    member_id      uuid PRIMARY KEY REFERENCES oams.workforce_members (member_id) ON DELETE CASCADE,
    favorite_keys  jsonb NOT NULL DEFAULT '[]'::jsonb,
    updated_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT member_launchpad_layouts_keys_array CHECK (jsonb_typeof(favorite_keys) = 'array')
);
