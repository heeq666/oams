-- SAML 2.0 服务提供方与 SCIM 2.0 供给：通用开源能力，不绑定具体客户。
-- 幂等，可重复执行。

ALTER TABLE oams.identity_providers
    ADD COLUMN IF NOT EXISTS saml_metadata_url   text,
    ADD COLUMN IF NOT EXISTS saml_metadata_xml   text,
    ADD COLUMN IF NOT EXISTS saml_entity_id      text,
    ADD COLUMN IF NOT EXISTS saml_metadata_fetched_at timestamptz;

-- SCIM 令牌：每个身份提供商可以签发多个，只存摘要，停用提供商即全部失效。
CREATE TABLE IF NOT EXISTS oams.identity_scim_tokens (
    token_id     uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    provider_id  uuid NOT NULL REFERENCES oams.identity_providers (provider_id) ON DELETE CASCADE,
    label        text NOT NULL DEFAULT '',
    token_digest bytea NOT NULL UNIQUE,
    created_by   uuid,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    revoked_at   timestamptz
);

CREATE INDEX IF NOT EXISTS identity_scim_tokens_provider_idx
    ON oams.identity_scim_tokens (provider_id)
    WHERE revoked_at IS NULL;
