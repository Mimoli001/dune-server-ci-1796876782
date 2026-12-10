use crate::{AppError, AppResult};
use sqlx::{Connection, PgConnection, PgPool};

/// PostgreSQL-only forward migrations executed under a cluster-wide advisory lock.
pub async fn run(pool: &PgPool) -> AppResult<()> {
    let mut connection = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock(hashtext('mezd_panel_schema_migrations'))")
        .execute(&mut *connection)
        .await?;
    let result = run_locked(&mut connection).await;
    let unlocked = sqlx::query("SELECT pg_advisory_unlock(hashtext('mezd_panel_schema_migrations'))")
        .execute(&mut *connection)
        .await;
    match result {
        Err(error) => Err(error),
        Ok(()) => {
            unlocked?;
            Ok(())
        }
    }
}

async fn run_locked(connection: &mut PgConnection) -> AppResult<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version BIGINT PRIMARY KEY,name TEXT NOT NULL,applied_at TIMESTAMPTZ NOT NULL DEFAULT now())",
    ).execute(&mut *connection).await?;

    // Baseline only a complete initial-prototype fingerprint. Checking a handful
    // of tables could otherwise suppress most of migration 1 and leave a database
    // that starts without notifications, tunnel, linking or audit objects.
    let prototype_tables = sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM pg_tables WHERE schemaname='public' AND tablename IN('users','service_identities','sessions','traffic_state','traffic_samples','top_sites','domain_usage_hourly','tunnel_endpoints','checkpoints','incidents','ai_conversations','ai_messages','action_requests','telegram_link_requests','audit_log','notifications')",
    ).fetch_one(&mut *connection).await?;
    let prototype_triggers = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM (SELECT expected.trigger_name FROM (VALUES('users_updated_at','users'),('incidents_updated_at','incidents'),('actions_updated_at','action_requests'),('conversations_updated_at','ai_conversations')) AS expected(trigger_name,table_name) JOIN pg_namespace AS table_schema ON table_schema.nspname='public' JOIN pg_class AS table_record ON table_record.relnamespace=table_schema.oid AND table_record.relname=expected.table_name AND table_record.relkind='r' JOIN pg_trigger AS trigger_record ON trigger_record.tgrelid=table_record.oid AND trigger_record.tgname=expected.trigger_name AND NOT trigger_record.tgisinternal AND trigger_record.tgenabled='O' JOIN pg_proc AS function_record ON function_record.oid=trigger_record.tgfoid AND function_record.proname='set_updated_at' JOIN pg_namespace AS function_schema ON function_schema.oid=function_record.pronamespace AND function_schema.nspname='public') AS exact_prototype_triggers",
    )
    .fetch_one(&mut *connection)
    .await?;
    let prototype_columns = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM information_schema.columns WHERE table_schema='public' AND table_name='traffic_state' AND column_name IN('user_id','xray_up','xray_down','initialized','last_sync_at','last_error')",
    )
    .fetch_one(&mut *connection)
    .await?;
    let prototype_complete = prototype_tables == 16 && prototype_triggers == 4 && prototype_columns == 6;
    if prototype_complete {
        sqlx::query("INSERT INTO schema_migrations(version,name) VALUES(1,'initial') ON CONFLICT(version) DO NOTHING")
            .execute(&mut *connection)
            .await?;
    } else if prototype_tables != 0 {
        return Err(AppError::Internal("an incomplete prototype schema exists; restore a checkpoint or migrate it explicitly before starting the panel".into()));
    }

    for (version, name) in MIGRATIONS {
        let applied = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=$1)")
            .bind(version)
            .fetch_one(&mut *connection)
            .await?;
        if applied {
            continue;
        }
        let mut transaction = connection.begin().await?;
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
            3 => {
                sqlx::raw_sql(include_str!("../migrations/0003_telegram_updates.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            4 => {
                sqlx::raw_sql(include_str!("../migrations/0004_notification_delivery.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            5 => {
                sqlx::raw_sql(include_str!("../migrations/0005_tunnel_activation_order.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            6 => {
                sqlx::raw_sql(include_str!("../migrations/0006_client_protocols.sql"))
                    .execute(&mut *transaction)
                    .await?;
            }
            _ => return Err(AppError::Internal(format!("unknown migration version {version}"))),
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

static MIGRATIONS: &[(i64, &str)] = &[
    (1, "initial"),
    (2, "accounted_usage"),
    (3, "telegram_updates"),
    (4, "notification_delivery"),
    (5, "tunnel_activation_order"),
    (6, "client_protocols"),
];
