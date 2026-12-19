-- 部门默认页面访问与按页面自定义部门权限：通用能力，幂等，可重复执行。
--
-- 存量公司根在迁移时写入 default_read=false，原有页面行为不变；之后新建的公司根没有配置行，
-- 按默认开启处理。成员是否可读由 oams.member_page_access 按当时的岗位任职、组织树与配置动态计算，
-- 不写入逐人/逐岗位的 permission_grants，也不改动目录同步写入的岗位授权。

CREATE TABLE IF NOT EXISTS oams.department_page_settings (
    org_unit_id         uuid PRIMARY KEY REFERENCES oams.org_units (org_unit_id) ON DELETE CASCADE,
    default_read        boolean NOT NULL DEFAULT true,
    include_descendants boolean NOT NULL DEFAULT true,
    root_pages_readable boolean NOT NULL DEFAULT true,
    updated_by          uuid REFERENCES oams.workforce_members (member_id) ON DELETE SET NULL,
    updated_at          timestamptz NOT NULL DEFAULT now()
);

INSERT INTO oams.department_page_settings (org_unit_id, default_read)
SELECT org_unit_id, false
FROM oams.org_units
WHERE unit_type = 'company'
ON CONFLICT (org_unit_id) DO NOTHING;

-- 有记录的页面 = 管理员已按页面自定义部门权限；interface_access 此时就是该页完整的部门清单。
-- 没有记录的页面 = 继续按部门默认规则计算（存量站点关闭默认规则时，interface_access 照旧是额外共享）。
CREATE TABLE IF NOT EXISTS oams.interface_access_policies (
    owner_org_unit_id uuid NOT NULL,
    slug              text NOT NULL,
    mode              text NOT NULL DEFAULT 'custom',
    updated_by        uuid REFERENCES oams.workforce_members (member_id) ON DELETE SET NULL,
    updated_at        timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_org_unit_id, slug),
    CONSTRAINT interface_access_policies_mode_check CHECK (mode = 'custom')
);

-- 单个成员的页面有效权限。SECURITY INVOKER；只读，不产生任何副作用。
-- 规则：
-- 1. 公司根配置开启时，成员在某个启用部门的有效岗位任职里（主职/兼任/代理，按期生效），
--    默认可读该部门及其下级部门的页面（父部门成员看子部门页面，子部门成员不看父部门页面）；
--    公司根页面由 root_pages_readable 决定是否对全部在职成员可读。
-- 2. 默认只读不包含编辑、参考；编辑/参考只来自原有授权范围，或管理员按页面自定义的部门权限。
-- 3. 页面有自定义清单时完全按清单，不再套用默认；清单按成员当前所在部门精确匹配（不向下级部门扩散），
--    勾选查看/编辑会直接对该部门成员生效。
-- 4. 公司根关闭默认规则时，保持原来的页面可见性口径（workforce.reports 读写 + 部门范围/共享）。
CREATE OR REPLACE FUNCTION oams.member_page_access(
    p_member uuid,
    p_owner uuid,
    p_slug text
) RETURNS TABLE (
    can_read boolean,
    can_write boolean,
    can_base boolean
)
LANGUAGE sql
STABLE
AS $function$
WITH RECURSIVE
member_ok AS (
    SELECT 1 AS ok
    FROM oams.workforce_members m
    WHERE m.member_id = p_member AND m.employment_status = 'active'
),
assignments AS (
    SELECT a.position_id
    FROM oams.position_assignments a
    WHERE a.member_id = p_member
      AND a.status IN ('active', 'scheduled')
      AND a.starts_at <= now()
      AND (a.ends_at IS NULL OR now() < a.ends_at)
),
seats AS (
    SELECT DISTINCT p.org_unit_id
    FROM assignments a
    JOIN oams.positions p ON p.position_id = a.position_id AND p.status = 'active'
),
active_seats AS (
    SELECT s.org_unit_id
    FROM seats s
    JOIN oams.org_units o ON o.org_unit_id = s.org_unit_id AND o.status = 'active'
),
ancestors(org_unit_id) AS (
    SELECT org_unit_id FROM seats
    UNION
    SELECT o.parent_org_unit_id
    FROM ancestors a
    JOIN oams.org_units o ON o.org_unit_id = a.org_unit_id
    WHERE o.parent_org_unit_id IS NOT NULL
),
grants AS (
    SELECT g.resource, g.action, g.effect, g.scope_type, g.scope_org_unit_id
    FROM oams.permission_grants g
    WHERE g.revoked_at IS NULL
      AND g.valid_from <= now()
      AND (g.valid_until IS NULL OR now() < g.valid_until)
      AND (
        (g.subject_type = 'member' AND g.member_id = p_member)
        OR (g.subject_type = 'position' AND g.position_id IN (SELECT position_id FROM assignments))
      )
),
flags AS (
    SELECT
        EXISTS (SELECT 1 FROM member_ok) AS active,
        COALESCE((
            SELECT bool_or(effect = 'deny') IS NOT TRUE AND bool_or(effect = 'allow') IS TRUE
            FROM grants
            WHERE resource = 'workforce.grants' AND action = 'manage' AND scope_type = 'all'
        ), false) AS admin,
        COALESCE((
            SELECT count(DISTINCT action) = 2 AND NOT COALESCE(bool_or(effect = 'deny'), false)
            FROM grants
            WHERE resource = 'workforce.reports' AND action IN ('read', 'submit')
        ), false) AS report_writer
),
department_scope AS (
    SELECT org_unit_id FROM seats
    UNION
    SELECT g.scope_org_unit_id
    FROM grants g
    WHERE g.scope_type = 'org_unit' AND g.scope_org_unit_id IS NOT NULL
    GROUP BY g.scope_org_unit_id
    HAVING NOT bool_or(g.effect = 'deny')
    UNION
    SELECT o.org_unit_id
    FROM oams.org_units o
    WHERE o.status = 'active' AND o.unit_type <> 'company'
      AND NOT EXISTS (SELECT 1 FROM seats)
      AND EXISTS (SELECT 1 FROM grants WHERE scope_type = 'all' AND effect = 'allow')
),
owner_chain(org_unit_id, parent_org_unit_id, unit_type, status) AS (
    SELECT o.org_unit_id, o.parent_org_unit_id, o.unit_type, o.status
    FROM oams.org_units o
    WHERE o.org_unit_id = p_owner
    UNION ALL
    SELECT p.org_unit_id, p.parent_org_unit_id, p.unit_type, p.status
    FROM oams.org_units p
    JOIN owner_chain c ON p.org_unit_id = c.parent_org_unit_id
),
policy AS (
    SELECT r.org_unit_id AS root_id,
           (r.status = 'active') AS root_active,
           COALESCE(s.default_read, true) AS enabled,
           COALESCE(s.include_descendants, true) AS include_descendants,
           COALESCE(s.root_pages_readable, true) AS root_pages_readable
    FROM owner_chain r
    LEFT JOIN oams.department_page_settings s ON s.org_unit_id = r.org_unit_id
    WHERE r.unit_type = 'company'
    LIMIT 1
),
legacy AS (
    SELECT
        COALESCE(bool_or(a.can_read), false) AS can_read,
        COALESCE(bool_or(a.can_write), false) AS can_write,
        COALESCE(bool_or(a.can_base), false) AS can_base
    FROM oams.interface_access a
    WHERE a.owner_org_unit_id = p_owner
      AND a.slug = p_slug
      AND a.org_unit_id IN (SELECT org_unit_id FROM ancestors)
),
custom_rows AS (
    SELECT
        COALESCE(bool_or(a.can_read), false) AS can_read,
        COALESCE(bool_or(a.can_write), false) AS can_write,
        COALESCE(bool_or(a.can_base), false) AS can_base
    FROM oams.interface_access a
    WHERE a.owner_org_unit_id = p_owner
      AND a.slug = p_slug
      AND a.org_unit_id IN (SELECT org_unit_id FROM active_seats)
),
default_access AS (
    SELECT EXISTS (
        SELECT 1
        FROM policy p
        WHERE p.enabled AND p.root_active
          AND EXISTS (SELECT 1 FROM member_ok)
          AND (
            (p.root_pages_readable AND p.root_id = p_owner)
            OR EXISTS (
                SELECT 1
                FROM owner_chain oc
                JOIN active_seats s ON s.org_unit_id = oc.org_unit_id
                WHERE oc.org_unit_id = p_owner OR p.include_descendants
            )
          )
    ) AS can_read
),
state AS (
    SELECT
        (SELECT active FROM flags) AS active,
        (SELECT admin FROM flags) AS admin,
        (SELECT report_writer FROM flags) AS report_writer,
        (SELECT COALESCE(enabled, false) FROM policy) AS policy_enabled,
        (SELECT can_read FROM default_access) AS default_read,
        EXISTS (
            SELECT 1 FROM oams.interface_access_policies p
            WHERE p.owner_org_unit_id = p_owner AND p.slug = p_slug
        ) AS custom,
        (
            (SELECT admin FROM flags)
            OR EXISTS (SELECT 1 FROM department_scope WHERE org_unit_id = p_owner)
        ) AS inside,
        COALESCE((SELECT can_read FROM legacy), false) AS legacy_read,
        COALESCE((SELECT can_write FROM legacy), false) AS legacy_write,
        COALESCE((SELECT can_base FROM legacy), false) AS legacy_base,
        COALESCE((SELECT can_read FROM custom_rows), false) AS custom_read,
        COALESCE((SELECT can_write FROM custom_rows), false) AS custom_write,
        COALESCE((SELECT can_base FROM custom_rows), false) AS custom_base
)
SELECT
    s.active AND (
        s.admin
        OR CASE
            WHEN NOT s.policy_enabled THEN s.report_writer AND (s.inside OR s.legacy_read)
            WHEN s.custom THEN s.custom_read OR (s.report_writer AND s.inside)
            ELSE s.default_read OR s.legacy_read OR (s.report_writer AND s.inside)
        END
    ) AS can_read,
    s.active AND (
        s.admin
        OR CASE
            WHEN NOT s.policy_enabled THEN s.report_writer AND (s.inside OR s.legacy_write)
            WHEN s.custom THEN s.custom_write OR (s.report_writer AND s.inside)
            ELSE s.legacy_write OR (s.report_writer AND s.inside)
        END
    ) AS can_write,
    s.active AND (
        s.admin
        OR CASE
            WHEN NOT s.policy_enabled THEN s.report_writer AND (s.inside OR s.legacy_base)
            WHEN s.custom THEN s.custom_base OR (s.report_writer AND s.inside)
            ELSE s.legacy_base OR (s.report_writer AND s.inside)
        END
    ) AS can_base
FROM state s
$function$;
