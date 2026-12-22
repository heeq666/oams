//! 数据库迁移：服务启动时自动补齐，`oams-server migrate` 手动执行同一份清单。
//!
//! 每条迁移在一个事务里执行，完成后记入 `oams.schema_migrations`，所以重复启动是安全的。
//! 旧库第一次带记录表启动时记录为空，会把全部迁移重跑一遍，因此每个脚本都必须幂等。
//! 站内更新只替换程序、不跑迁移，启动时这一步是它唯一的兜底。

use std::collections::HashSet;

use sqlx::{Connection, PgConnection, PgPool};

/// 按文件名顺序执行，只追加、不改写；新迁移用下一个编号。
pub const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_identity_providers",
        include_str!("../../migrations/0001_identity_providers.sql"),
    ),
    (
        "0002_local_passwords",
        include_str!("../../migrations/0002_local_passwords.sql"),
    ),
    (
        "0003_member_invitations",
        include_str!("../../migrations/0003_member_invitations.sql"),
    ),
    (
        "0004_usernames",
        include_str!("../../migrations/0004_usernames.sql"),
    ),
    (
        "0005_saml_scim",
        include_str!("../../migrations/0005_saml_scim.sql"),
    ),
    (
        "0006_saml_signing_slo",
        include_str!("../../migrations/0006_saml_signing_slo.sql"),
    ),
    (
        "0007_first_login_password",
        include_str!("../../migrations/0007_first_login_password.sql"),
    ),
    (
        "0008_announcements_updates",
        include_str!("../../migrations/0008_announcements_updates.sql"),
    ),
    (
        "0009_entry_file_versions",
        include_str!("../../migrations/0009_entry_file_versions.sql"),
    ),
    (
        "0010_external_sources",
        include_str!("../../migrations/0010_external_sources.sql"),
    ),
    (
        "0011_notifications",
        include_str!("../../migrations/0011_notifications.sql"),
    ),
    (
        "0012_review_settings",
        include_str!("../../migrations/0012_review_settings.sql"),
    ),
    (
        "0013_parent_entries",
        include_str!("../../migrations/0013_parent_entries.sql"),
    ),
    (
        "0014_saved_views",
        include_str!("../../migrations/0014_saved_views.sql"),
    ),
    (
        "0015_systems",
        include_str!("../../migrations/0015_systems.sql"),
    ),
    (
        "0016_system_deployments",
        include_str!("../../migrations/0016_system_deployments.sql"),
    ),
    (
        "0017_embed_tokens",
        include_str!("../../migrations/0017_embed_tokens.sql"),
    ),
    (
        "0018_invitation_optional_position",
        include_str!("../../migrations/0018_invitation_optional_position.sql"),
    ),
    (
        "0019_directory_sync",
        include_str!("../../migrations/0019_directory_sync.sql"),
    ),
    (
        "0020_department_page_access",
        include_str!("../../migrations/0020_department_page_access.sql"),
    ),
    (
        "0021_member_launchpad_layouts",
        include_str!("../../migrations/0021_member_launchpad_layouts.sql"),
    ),
];

/// 多实例同时启动时只让一个跑迁移，另一个等它做完再读记录表。
const LOCK_KEY: i64 = 917_264_501;

/// 执行所有还没记录的迁移，返回这次实际执行的条数。
pub async fn apply(pool: &PgPool) -> Result<usize, String> {
    let mut conn = pool
        .acquire()
        .await
        .map_err(|_| "连不上数据库，无法执行迁移".to_owned())?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await
        .map_err(|error| format!("拿不到迁移锁：{error}"))?;
    let result = apply_locked(&mut conn).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await;
    result
}

async fn apply_locked(conn: &mut PgConnection) -> Result<usize, String> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS oams.schema_migrations (
             version    text PRIMARY KEY,
             applied_at timestamptz NOT NULL DEFAULT now()
         )",
    )
    .execute(&mut *conn)
    .await
    .map_err(|error| format!("无法创建迁移记录表：{error}"))?;
    let applied: HashSet<String> = sqlx::query_scalar("SELECT version FROM oams.schema_migrations")
        .fetch_all(&mut *conn)
        .await
        .map_err(|error| format!("无法读取迁移记录：{error}"))?
        .into_iter()
        .collect();
    let mut count = 0;
    for (version, sql) in MIGRATIONS {
        if applied.contains(*version) {
            continue;
        }
        let mut tx = conn
            .begin()
            .await
            .map_err(|error| format!("无法开始迁移事务：{error}"))?;
        sqlx::raw_sql(sql)
            .execute(&mut *tx)
            .await
            .map_err(|error| format!("迁移 {version} 失败：{error}"))?;
        sqlx::query("INSERT INTO oams.schema_migrations (version) VALUES ($1)")
            .bind(version)
            .execute(&mut *tx)
            .await
            .map_err(|error| format!("无法记录迁移 {version}：{error}"))?;
        tx.commit()
            .await
            .map_err(|error| format!("无法提交迁移 {version}：{error}"))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::MIGRATIONS;

    #[test]
    fn migrations_are_ordered_unique_and_not_empty() {
        let mut previous = "";
        let mut seen = std::collections::HashSet::new();
        for (version, sql) in MIGRATIONS {
            assert!(*version > previous, "迁移顺序错乱：{version}");
            assert!(seen.insert(*version), "迁移重复：{version}");
            assert!(!sql.trim().is_empty(), "迁移为空：{version}");
            previous = version;
        }
    }
}
