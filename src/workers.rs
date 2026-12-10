use crate::{traffic, tunnel, AppState};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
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
    let reconciliation_state = state.clone();
    let mut reconciliation_shutdown = shutdown.clone();
    let reconciliation_worker = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(300));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if let Err(error) = crate::masterdnsvpn::sync_existing_users(&reconciliation_state).await {
                        tracing::warn!(%error, "protocol reconciliation worker failed");
                    }
                },
                _ = reconciliation_shutdown.changed() => break,
            }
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
                    if let Err(error)=tunnel::probe(&endpoint.quick_hostname,&tunnel_state.config.default_ws_path,&tunnel_state.http).await{
                        failures = failures.saturating_add(1);
                        tracing::warn!(hostname=%endpoint.quick_hostname,%error,consecutive_failures=failures,"active quick tunnel probe failed");
                        match tunnel::record_probe_failure(&tunnel_state,&endpoint).await {
                            Ok(true) => {
                                let _=crate::notifications::queue_admins_once(&tunnel_state,"tunnel.unhealthy",serde_json::json!({"hostname":endpoint.quick_hostname})).await;
                            }
                            Ok(false) => failures = 0,
                            Err(error) => tracing::warn!(%error,"could not record Quick Tunnel health failure"),
                        }
                        if failures >= 3 {
                            let _=tunnel::retire(&tunnel_state.pool,&endpoint).await;
                            failures = 0;
                        }
                    }else{
                        failures = 0;
                        if let Err(error)=tunnel::record_probe_success(&tunnel_state.pool,&endpoint).await {
                            tracing::warn!(%error,"could not record Quick Tunnel health success");
                        }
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
    let mut workers = vec![
        traffic_worker,
        reconciliation_worker,
        cleanup_worker,
        tunnel_worker,
        notification_worker,
    ];
    if let Some(path) = std::env::var_os("XRAY_ACCESS_LOG_PATH").filter(|path| !path.is_empty()) {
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
    let mut reader = loop {
        match File::open(&path).await {
            Ok(file) => {
                let mut reader = BufReader::new(file);
                match reader.seek(std::io::SeekFrom::End(0)).await {
                    Ok(_) => break reader,
                    Err(error) => tracing::warn!(%error,"could not seek Xray access log"),
                }
            }
            Err(error) => tracing::warn!(?path,%error,"Xray access log is not readable; retrying"),
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = shutdown.changed() => return,
        }
    };
    let mut position = log_metadata(&path).await.map_or(0, |meta| meta.1);
    let mut identity = log_metadata(&path).await;
    let mut identities = traffic::identity_email_map(&state.pool).await.unwrap_or_default();
    let mut refresh = tokio::time::interval(Duration::from_secs(60));
    let mut domain_flush = tokio::time::interval(Duration::from_secs(1));
    let mut domain_events = HashMap::new();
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
                                if let Some(domain)=traffic::normalize_domain(&event.domain){
                                    if domain_events.len()>=2048 {
                                        flush_domain_events(&state,&mut domain_events).await;
                                    }
                                    let connections=domain_events.entry((user_id,domain)).or_insert(0_i64);
                                    *connections=connections.saturating_add(1);
                                }
                            }
                        }
                    },
                    Err(error)=>{tracing::warn!(%error,"Xray access log worker failed");flush_domain_events(&state,&mut domain_events).await;break}
                }
            },
            _=refresh.tick()=>{identities=traffic::identity_email_map(&state.pool).await.unwrap_or(identities);},
            _=domain_flush.tick()=>{flush_domain_events(&state,&mut domain_events).await;},
            _=shutdown.changed()=>{flush_domain_events(&state,&mut domain_events).await;break},
        }
    }
}

async fn flush_domain_events(state: &AppState, events: &mut HashMap<(uuid::Uuid, String), i64>) {
    if events.is_empty() {
        return;
    }
    let events = std::mem::take(events);
    if let Err(error) = traffic::record_domain_events(&state.pool, &events).await {
        tracing::warn!(%error,event_groups=events.len(),"could not store batched Xray domain events");
    }
}
