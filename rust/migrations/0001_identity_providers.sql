-- 身份提供商（SSO）接入：设置页维护、登录时按配置发起 OIDC。
-- 幂等，可重复执行。设计见 docs/architecture/identity-providers.md。

CREATE TABLE IF NOT EXISTS oams.identity_providers (
    provider_id      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name             text NOT NULL,
    protocol         text NOT NULL DEFAULT 'oidc',
    issuer           text NOT NULL,
    client_id        text NOT NULL,
    client_secret    text,
    scopes           text NOT NULL DEFAULT 'openid profile email',
    tenant_id        text NOT NULL DEFAULT '',
    claim_subject    text NOT NULL DEFAULT 'sub',
    claim_employee   text NOT NULL DEFAULT 'employee_number',
    claim_name       text NOT NULL DEFAULT 'name',
    claim_department text NOT NULL DEFAULT '',
    link_policy      text NOT NULL DEFAULT 'existing_member',
    status           text NOT NULL DEFAULT 'draft',
    enforced         boolean NOT NULL DEFAULT false,
    logout_url       text,
    last_tested_at   timestamptz,
    last_test_ok     boolean,
    created_by       uuid,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT identity_providers_protocol_check CHECK (protocol IN ('oidc', 'saml')),
    CONSTRAINT identity_providers_status_check CHECK (status IN ('draft', 'active', 'disabled')),
    CONSTRAINT identity_providers_link_policy_check CHECK (link_policy IN ('existing_member', 'pending_link'))
);

-- 同时最多一个强制登录来源由服务端保证；这里只给启用状态建索引。
CREATE INDEX IF NOT EXISTS identity_providers_active_idx
    ON oams.identity_providers (status, enforced);

-- 一个外部主体只能绑到一个成员：provider + tenant + subject 唯一。
CREATE UNIQUE INDEX IF NOT EXISTS member_external_identities_subject_key
    ON oams.member_external_identities (provider, tenant_id, subject_id);

-- 同一成员的同一外部主体也只需一条。
CREATE UNIQUE INDEX IF NOT EXISTS member_external_identities_member_key
    ON oams.member_external_identities (member_id, provider, tenant_id, subject_id);
