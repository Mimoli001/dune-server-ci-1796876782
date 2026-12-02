use crate::AppResult;
use sqlx::PgPool;

/// PostgreSQL-only forward migrations. Keeping this runner local avoids pulling
/// MySQL/SQLite drivers and their unrelated native security surface into the panel.
pub async fn run(pool: &PgPool) -> AppResult<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version BIGINT PRIMARY KEY,name TEXT NOT NULL,applied_at TIMESTAMPTZ NOT NULL DEFAULT now())",
    ).execute(pool).await?;
    // Compatibility with databases created by the initial SQLx-based prototype.
    let initial_exists = sqlx::query_scalar::<_, Option<String>>("SELECT to_regclass('public.users')")
        .fetch_one(pool)
        .await?
        .is_some();
    if initial_exists {
        sqlx::query("INSERT INTO schema_migrations(version,name) VALUES(1,'initial') ON CONFLICT(version) DO NOTHING")
            .execute(pool)
            .await?;
    }
    for (version, name) in MIGRATIONS {
        let applied = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=$1)")
            .bind(version)
            .fetch_one(pool)
            .await?;
        if applied {
            continue;
        }
        let mut transaction = pool.begin().await?;
        match version {
            1 => {
                sqlx::raw_sql(include_str!("../migrations/0001_initial.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            2 => {
                sqlx::raw_sql(include_str!("../migrations/0002_accounted_usage.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            _ => {
                return Err(crate::AppError::Internal(format!(
                    "unknown migration version {version}"
                )))
            }
        }
        sqlx::query("INSERT INTO schema_migrations(version,name) VALUES($1,$2)")
            .bind(version)
            .bind(name)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        tracing::info!(version, name, "database migration applied");
    }
    Ok(())
}

static MIGRATIONS: &[(i64, &str)] = &[(1, "initial"), (2, "accounted_usage")];
