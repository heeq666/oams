-- 可配置评审：部门这一级通过后，是否还要公司管理员再签一次。
CREATE TABLE IF NOT EXISTS oams.review_settings (
    org_unit_id    uuid PRIMARY KEY REFERENCES oams.org_units (org_unit_id) ON DELETE CASCADE,
    company_review boolean NOT NULL DEFAULT true,
    updated_at     timestamptz NOT NULL DEFAULT now()
);
