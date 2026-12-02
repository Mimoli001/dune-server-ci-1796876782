use crate::{traffic, tunnel, AppState};
use chrono::Utc;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, AsyncSeekExt, BufReader},
    sync::watch,
    task::JoinHandle,
};

pub fn spawn(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) -> Vec<JoinHandle<()>> {
    let traffic_state = state.clone();
    let mut traffic_shutdown = shutdown.clone();
    let traffic_worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(crate::AppConfig::worker_interval());
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {_ = interval.tick()=>{if let Err(error)=traffic::sync_all(&traffic_state).await{tracing::error!(%error,"traffic worker failed");}},_=traffic_shutdown.changed()=>break}
        }
    });
    let cleanup_state = state.clone();
    let mut cleanup_shutdown = shutdown.clone();
    let cleanup_worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tokio::select! {_=interval.tick()=>{
                let _=sqlx::query("DELETE FROM sessions WHERE expires_at<now()-interval '7 days' OR revoked_at<now()-interval '7 days'").execute(&cleanup_state.pool).await;
                let _=sqlx::query("DELETE FROM telegram_link_requests WHERE expires_at<now()-interval '1 day'").execute(&cleanup_state.pool).await;
                let _=sqlx::query("DELETE FROM action_requests WHERE expires_at<now()-interval '1 day' AND status IN ('proposed','rejected','failed','done')").execute(&cleanup_state.pool).await;
                let _=sqlx::query("DELETE FROM telegram_updates WHERE received_at<now()-interval '7 days'").execute(&cleanup_state.pool).await;
                let _=sqlx::query("UPDATE action_requests SET status='failed',result='{\"error\":\"expired during execution\"}' WHERE status='executing' AND expires_at<now()-interval '1 day'").execute(&cleanup_state.pool).await;
                cleanup_state.login_limiter.retain_recent(Duration::from_secs(86400));cleanup_state.link_limiter.retain_recent(Duration::from_secs(86400));
            },_=cleanup_shutdown.changed()=>break}
        }
    });
    let tunnel_state = state.clone();
    let mut tunnel_shutdown = shutdown.clone();
    let tunnel_worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(120));
        let mut failures = 0_u8;
        let mut observed_hostname = String::new();
        loop {
            tokio::select! {_=interval.tick()=>{
                if let Ok(Some(endpoint))=tunnel::active(&tunnel_state.pool).await{
                    if observed_hostname != endpoint.quick_hostname {
                        observed_hostname = endpoint.quick_hostname.clone();
                        failures = 0;
                    }
                    if let Err(error)=tunnel::probe(&endpoint.quick_hostname,&tunnel_state.http).await{
                        failures = failures.saturating_add(1);
                        tracing::warn!(hostname=%endpoint.quick_hostname,%error,consecutive_failures=failures,"active quick tunnel probe failed");
                        let _=sqlx::query("INSERT INTO incidents(id,kind,severity,status,sanitized_context) SELECT $1,'quick_tunnel_unhealthy','critical','open',$2 WHERE NOT EXISTS(SELECT 1 FROM incidents WHERE kind='quick_tunnel_unhealthy' AND status NOT IN('resolved'))")
                            .bind(uuid::Uuid::new_v4()).bind(serde_json::json!({"hostname":endpoint.quick_hostname,"upstream":endpoint.upstream_hostname,"time":Utc::now()})).execute(&tunnel_state.pool).await;
                        let _=crate::notifications::queue_admins_once(&tunnel_state,"tunnel.unhealthy",serde_json::json!({"hostname":endpoint.quick_hostname})).await;
                        if failures >= 3 {
                            let _=tunnel::retire(&tunnel_state.pool,endpoint.id).await;
                            failures = 0;
                        }
                    }else{
                        failures = 0;
                        let _=sqlx::query("UPDATE tunnel_endpoints SET last_healthcheck_at=now() WHERE id=$1").bind(endpoint.id).execute(&tunnel_state.pool).await;
                        let _=sqlx::query("UPDATE incidents SET status='resolved',resolved_at=now() WHERE kind='quick_tunnel_unhealthy' AND status<>'resolved'").execute(&tunnel_state.pool).await;
                    }
                }
            },_=tunnel_shutdown.changed()=>break}
        }
    });
    let notification_state = state.clone();
    let mut notification_shutdown = shutdown.clone();
    let notification_worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(20));
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if let Err(error) = crate::notifications::deliver_pending(&notification_state).await {
                        tracing::debug!(%error,"notification delivery failed");
                    }
                },
                _ = notification_shutdown.changed() => break,
            }
        }
    });
    let mut workers = vec![traffic_worker, cleanup_worker, tunnel_worker, notification_worker];
    if let Some(path) = std::env::var_os("XRAY_ACCESS_LOG_PATH") {
        let access_state = state.clone();
        let access_shutdown = shutdown.clone();
        workers.push(tokio::spawn(access_log_worker(
            access_state,
            PathBuf::from(path),
            access_shutdown,
        )));
    }
    let _ = &mut shutdown;
    workers
}

async fn log_metadata(path: &std::path::Path) -> Option<(u64, u64)> {
    let metadata = tokio::fs::metadata(path).await.ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.ino(), metadata.len()))
    }
    #[cfg(not(unix))]
    {
        Some((0, metadata.len()))
    }
}

async fn access_log_worker(state: Arc<AppState>, path: PathBuf, mut shutdown: watch::Receiver<bool>) {
    let Ok(file) = File::open(&path).await else {
        tracing::warn!(?path, "Xray access log is not readable");
        return;
    };
    let mut reader = BufReader::new(file);
    if let Err(error) = reader.seek(std::io::SeekFrom::End(0)).await {
        tracing::warn!(%error,"could not seek Xray access log");
        return;
    }
    let mut position = log_metadata(&path).await.map_or(0, |meta| meta.1);
    let mut identity = log_metadata(&path).await;
    let mut identities = traffic::identity_email_map(&state.pool).await.unwrap_or_default();
    let mut refresh = tokio::time::interval(Duration::from_secs(60));
    loop {
        let mut line = String::new();
        tokio::select! {
            result=reader.read_line(&mut line)=>{
                match result{
                    Ok(0)=>{
                        if let Some(current)=log_metadata(&path).await {
                            if identity.map(|meta|meta.0) != Some(current.0) || current.1 < position {
                                match File::open(&path).await {
                                    Ok(file)=>{reader=BufReader::new(file);position=0;identity=Some(current);},
                                    Err(error)=>{tracing::debug!(%error,"could not reopen rotated Xray access log");}
                                }
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    },
                    Ok(_)=>{
                        position=position.saturating_add(line.len() as u64);
                        if let Some(event)=traffic::parse_access_log(&line){
                            if let Some(user_id)=traffic::user_id_for_email(&event.email,&identities){
                                if let Err(error)=traffic::record_domain_event(&state.pool,user_id,&event.domain).await{tracing::debug!(%error,"domain event not stored");}
                            }
                        }
                    },
                    Err(error)=>{tracing::warn!(%error,"Xray access log worker failed");break}
                }
            },
            _=refresh.tick()=>{identities=traffic::identity_email_map(&state.pool).await.unwrap_or(identities);},
            _=shutdown.changed()=>break,
        }
    }
}
