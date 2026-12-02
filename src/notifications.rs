use crate::{telegram::escape, AppResult, AppState};
use serde_json::Value;
use uuid::Uuid;

pub async fn queue_admins(state: &AppState, kind: &str, payload: Value) -> AppResult<()> {
    let admins = sqlx::query_as::<_, (Uuid,)>("SELECT id FROM users WHERE role='admin' AND telegram_id IS NOT NULL")
        .fetch_all(&state.pool)
        .await?;
    for (admin_id,) in admins {
        sqlx::query("INSERT INTO notifications(id,user_id,kind,payload) VALUES($1,$2,$3,$4)")
            .bind(Uuid::new_v4())
            .bind(admin_id)
            .bind(kind)
            .bind(&payload)
            .execute(&state.pool)
            .await?;
    }
    Ok(())
}

pub async fn queue_admins_once(state: &AppState, kind: &str, payload: Value) -> AppResult<()> {
    let admins = sqlx::query_as::<_, (Uuid,)>("SELECT id FROM users WHERE role='admin' AND telegram_id IS NOT NULL")
        .fetch_all(&state.pool)
        .await?;
    for (admin_id,) in admins {
        sqlx::query("INSERT INTO notifications(id,user_id,kind,payload) SELECT $1,$2,$3,$4 WHERE EXISTS(SELECT 1 FROM users WHERE id=$2 AND telegram_id IS NOT NULL) AND NOT EXISTS(SELECT 1 FROM notifications WHERE user_id=$2 AND kind=$3 AND created_at>now()-interval '20 hours')")
            .bind(Uuid::new_v4()).bind(admin_id).bind(kind).bind(&payload).execute(&state.pool).await?;
    }
    Ok(())
}

pub async fn queue_user_once(state: &AppState, user_id: Uuid, kind: &str, payload: Value) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO notifications(id,user_id,kind,payload) SELECT $1,$2,$3,$4 WHERE EXISTS(SELECT 1 FROM users WHERE id=$2 AND telegram_id IS NOT NULL) AND NOT EXISTS(SELECT 1 FROM notifications WHERE user_id=$2 AND kind=$3 AND created_at>now()-interval '20 hours')"
    ).bind(Uuid::new_v4()).bind(user_id).bind(kind).bind(payload).execute(&state.pool).await?;
    Ok(())
}

pub async fn deliver_pending(state: &AppState) -> AppResult<()> {
    let pending = sqlx::query_as::<_, (Uuid,String,Value,Option<i64>,String)>(
        "SELECT n.id,n.kind,n.payload,u.telegram_id,u.language FROM notifications n JOIN users u ON u.id=n.user_id WHERE n.status='pending' AND n.attempts<5 AND u.telegram_id IS NOT NULL ORDER BY n.created_at LIMIT 20"
    ).fetch_all(&state.pool).await?;
    for (id, kind, payload, telegram_id, language) in pending {
        let Some(telegram_id) = telegram_id else { continue };
        let text = render(&language, &kind, &payload);
        match state.telegram.send_message(telegram_id, &text, None).await {
            Ok(()) => {
                sqlx::query("UPDATE notifications SET status='sent',sent_at=now(),attempts=attempts+1 WHERE id=$1")
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
            }
            Err(error) => {
                sqlx::query("UPDATE notifications SET status=CASE WHEN attempts>=4 THEN 'failed' ELSE 'pending' END,attempts=attempts+1,last_error=$2 WHERE id=$1")
                .bind(id).bind(error.to_string().chars().take(300).collect::<String>()).execute(&state.pool).await?;
            }
        }
    }
    Ok(())
}

fn render(language: &str, kind: &str, payload: &Value) -> String {
    let username = payload.get("username").and_then(Value::as_str).unwrap_or("user");
    let hostname = payload.get("hostname").and_then(Value::as_str).unwrap_or("");
    let percent = payload.get("percent").and_then(Value::as_i64).unwrap_or(0);
    let english = language != "fa";
    let (title, body) = match kind {
        "tunnel.active" if english => (
            "Tunnel activated",
            format!("{hostname} is healthy and connected to t.go.mezd.ir. Update subscriptions; UUIDs did not change."),
        ),
        "tunnel.active" => (
            "تانل فعال شد",
            format!("{hostname} به t.go.mezd.ir متصل شد. اشتراک را به‌روزرسانی کنید؛ UUID تغییر نکرده است."),
        ),
        "user.quota" if english => (
            "Quota warning",
            format!("{username} has reached {percent}% of the assigned quota."),
        ),
        "user.quota" => ("هشدار حجم", format!("{username} به {percent}٪ حجم مصرفی رسیده است.")),
        "user.expiry" if english => (
            "Expiry warning",
            format!("The service for {username} expires within 24 hours."),
        ),
        "user.expiry" => ("هشدار انقضا", format!("سرویس {username} ظرف ۲۴ ساعت منقضی می‌شود.")),
        "user.disabled" if english => (
            "Service disabled",
            format!("{username} was disabled after reaching its time or quota limit."),
        ),
        "user.disabled" => (
            "سرویس غیرفعال شد",
            format!("{username} به حد زمان یا حجم رسید و غیرفعال شد."),
        ),
        "checkpoint" if english => (
            "Checkpoint requested",
            "A guarded checkpoint was requested. Avoid risky actions until it completes.".into(),
        ),
        "checkpoint" => (
            "درخواست چک‌پوینت",
            "چک‌پوینت درخواست شد. تا تکمیل آن از عملیات پرخطر خودداری کنید.".into(),
        ),
        _ if english => (
            "Mezd notification",
            "A system event was recorded. Open the administration panel for details.".into(),
        ),
        _ => (
            "اعلان مزد",
            "یک رویداد سیستمی ثبت شد. برای جزئیات پنل مدیریت را باز کنید.".into(),
        ),
    };
    format!("<b>{}</b>\n\n{}", escape(title), escape(&body))
}
