-- SAML 请求签名与单点登出：SP 密钥、会话里的 NameID/SessionIndex。
-- 幂等，可重复执行。

ALTER TABLE oams.identity_providers
    ADD COLUMN IF NOT EXISTS sp_private_key text,
    ADD COLUMN IF NOT EXISTS sp_certificate text;

ALTER TABLE oams.workforce_sessions
    ADD COLUMN IF NOT EXISTS saml_name_id text,
    ADD COLUMN IF NOT EXISTS saml_session_index text;
