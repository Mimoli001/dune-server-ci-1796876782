use crate::{
    config::AppConfig,
    domain::{ServiceIdentity, UserRecord},
    security::token_hash,
    AppError, AppResult,
};
use async_trait::async_trait;
use reqwest::{header, StatusCode};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct XrayTraffic {
    pub up: i64,
    pub down: i64,
}

#[async_trait]
pub trait XrayService: Send + Sync {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()>;
    async fn set_enabled(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()>;
    async fn delete_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()>;
    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic>;
    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()>;
}

pub struct ThreeXuiClient {
    http: reqwest::Client,
    base_url: String,
    username: secrecy::SecretString,
    password: secrecy::SecretString,
    inbound_id: i64,
    session_cookie: Arc<RwLock<Option<String>>>,
}

impl ThreeXuiClient {
    pub fn new(config: &AppConfig, http: reqwest::Client) -> Self {
        let prefix = config.xray_web_base_path.trim_matches('/');
        Self {
            http,
            base_url: if prefix.is_empty() {
                config.xray_base_url.clone()
            } else {
                format!("{}/{}", config.xray_base_url, prefix)
            },
            username: config.xray_username.clone(),
            password: config.xray_password.clone(),
            inbound_id: config.xray_inbound_id,
            session_cookie: Arc::new(RwLock::new(None)),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn login(&self) -> AppResult<String> {
        let response = self
            .http
            .post(self.endpoint("/login"))
            .form(&[
                ("username", self.username.expose_secret()),
                ("password", self.password.expose_secret()),
            ])
            .header("X-Requested-With", "XMLHttpRequest")
            .send()
            .await?;
        let status = response.status();
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::to_owned);
        let body = response.text().await?;
        if !status.is_success() {
            return Err(AppError::Upstream(format!("3x-ui login returned HTTP {status}")));
        }
        let value: Value = serde_json::from_str(&body)
            .map_err(|_| AppError::Upstream("3x-ui login returned non-JSON content".into()))?;
        if value.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(AppError::Upstream(
                "3x-ui rejected its configured credentials or returned an incompatible response".into(),
            ));
        }
        let cookie = cookie.ok_or_else(|| AppError::Upstream("3x-ui login did not return a session cookie".into()))?;
        *self.session_cookie.write().await = Some(cookie.clone());
        Ok(cookie)
    }

    async fn cookie(&self) -> AppResult<String> {
        if let Some(cookie) = self.session_cookie.read().await.clone() {
            return Ok(cookie);
        }
        self.login().await
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> AppResult<Value> {
        let mut last_status = None;
        for attempt in 0..2 {
            let cookie = self.cookie().await?;
            let mut request = self
                .http
                .request(method.clone(), self.endpoint(path))
                .header(header::COOKIE, cookie)
                .header("X-Requested-With", "XMLHttpRequest");
            if let Some(body) = body.clone() {
                request = request.json(&body);
            }
            let response = request.send().await?;
            let status = response.status();
            last_status = Some(status);
            let text = response.text().await?;
            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) && attempt == 0 {
                *self.session_cookie.write().await = None;
                continue;
            }
            if !status.is_success() {
                return Err(AppError::Upstream(format!("3x-ui {path} returned HTTP {status}")));
            }
            let value: Value = serde_json::from_str(&text).map_err(|_| {
                AppError::Upstream("3x-ui returned an empty or non-JSON response; session may have expired".into())
            })?;
            if value.get("success").and_then(Value::as_bool) != Some(true) {
                let message = value
                    .get("msg")
                    .and_then(Value::as_str)
                    .unwrap_or("3x-ui rejected the operation");
                return Err(AppError::Upstream(message.to_owned()));
            }
            return Ok(value);
        }
        Err(AppError::Upstream(format!(
            "3x-ui authentication failed ({})",
            last_status.map_or_else(|| "unknown".into(), |s| s.to_string())
        )))
    }

    fn client_settings(user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<Value> {
        let expiry_time = user.expires_at.timestamp_millis();
        let sub_id = &token_hash(&identity.subscription_token)[..24];
        Ok(json!({
            "id": identity.vless_uuid.to_string(), "flow": "", "email": client_email(identity),
            "limitIp": 0, "totalGB": user.quota_bytes, "expiryTime": expiry_time,
            "enable": enabled, "tgId": user.telegram_id.map_or_else(String::new, |id| id.to_string()),
            "subId": sub_id, "reset": 0
        }))
    }

    fn client_payload(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<Value> {
        Ok(
            json!({"id": self.inbound_id, "settings": serde_json::to_string(&json!({"clients":[Self::client_settings(user,identity,enabled)?]}))
            .map_err(|error| AppError::Internal(error.to_string()))?}),
        )
    }

    async fn update(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        let payload = self.client_payload(user, identity, enabled)?;
        self.send(
            reqwest::Method::POST,
            &format!("/panel/api/inbounds/updateClient/{}", identity.vless_uuid),
            Some(payload),
        )
        .await?;
        Ok(())
    }
}

#[async_trait]
impl XrayService for ThreeXuiClient {
    async fn sync_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        let payload = self.client_payload(user, identity, user.enabled)?;
        match self
            .send(reqwest::Method::POST, "/panel/api/inbounds/addClient", Some(payload))
            .await
        {
            Ok(_) => Ok(()),
            Err(AppError::Upstream(message))
                if message.to_ascii_lowercase().contains("exist")
                    || message.to_ascii_lowercase().contains("duplicate")
                    || message.to_ascii_lowercase().contains("already in use") =>
            {
                self.update(user, identity, user.enabled).await
            }
            Err(error) => Err(error),
        }
    }

    async fn set_enabled(&self, user: &UserRecord, identity: &ServiceIdentity, enabled: bool) -> AppResult<()> {
        self.update(user, identity, enabled).await
    }

    async fn delete_user(&self, user: &UserRecord, identity: &ServiceIdentity) -> AppResult<()> {
        let result = self
            .send(
                reqwest::Method::POST,
                &format!(
                    "/panel/api/inbounds/{}/delClient/{}",
                    self.inbound_id, identity.vless_uuid
                ),
                Some(json!({})),
            )
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(AppError::Upstream(message))
                if {
                    let message = message.to_ascii_lowercase();
                    ["last", "at least", "minimum", "one client", "no client remained"]
                        .iter()
                        .any(|needle| message.contains(needle))
                } =>
            {
                // Some 3x-ui versions reject deleting the sole client. A disabled
                // tombstone is safe after the local panel record is removed.
                self.set_enabled(user, identity, false).await
            }
            Err(error) => Err(error),
        }
    }

    async fn traffic(&self, identity: &ServiceIdentity) -> AppResult<XrayTraffic> {
        let value = self
            .send(
                reqwest::Method::GET,
                &format!("/panel/api/inbounds/getClientTraffics/{}", client_email(identity)),
                None,
            )
            .await?;
        let object = value
            .get("obj")
            .filter(|v| !v.is_null())
            .ok_or_else(|| AppError::Upstream("3x-ui returned no client traffic object".into()))?;
        #[derive(Deserialize)]
        struct Traffic {
            up: i64,
            down: i64,
        }
        let traffic: Traffic = serde_json::from_value(object.clone())
            .map_err(|_| AppError::Upstream("unexpected 3x-ui traffic response".into()))?;
        if traffic.up < 0 || traffic.down < 0 {
            return Err(AppError::Upstream(
                "3x-ui returned a negative traffic counter; the previous baseline was preserved".into(),
            ));
        }
        Ok(XrayTraffic {
            up: traffic.up,
            down: traffic.down,
        })
    }

    async fn reset_traffic(&self, identity: &ServiceIdentity) -> AppResult<()> {
        self.send(
            reqwest::Method::POST,
            &format!(
                "/panel/api/inbounds/{}/resetClientTraffic/{}",
                self.inbound_id,
                client_email(identity)
            ),
            Some(json!({})),
        )
        .await?;
        Ok(())
    }
}

pub fn client_email(identity: &ServiceIdentity) -> String {
    format!("u_{}", identity.vless_uuid.simple())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::random_token;
    use chrono::{Duration, Utc};
    use uuid::Uuid;

    fn identity() -> ServiceIdentity {
        ServiceIdentity {
            user_id: Uuid::new_v4(),
            vless_uuid: Uuid::new_v4(),
            subscription_token: random_token(32),
            ws_path: "/ws".into(),
            created_at: Utc::now(),
            revoked_at: None,
        }
    }
    fn test_client(base_url: String) -> ThreeXuiClient {
        ThreeXuiClient {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            base_url,
            username: secrecy::SecretString::from("test"),
            password: secrecy::SecretString::from("test-password"),
            inbound_id: 1,
            session_cookie: Arc::new(RwLock::new(Some("session=test".into()))),
        }
    }

    fn user() -> UserRecord {
        UserRecord {
            id: Uuid::new_v4(),
            username: "test".into(),
            password_hash: String::new(),
            role: "user".into(),
            quota_bytes: 1000,
            used_bytes: 0,
            expires_at: Utc::now() + Duration::days(1),
            enabled: true,
            language: "en".into(),
            telegram_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }
    #[test]
    fn email_is_stable() {
        assert_eq!(client_email(&identity()).len(), 34);
    }
    #[test]
    fn payload_contains_uuid_and_millisecond_expiry() {
        let identity = identity();
        let user = user();
        let value = ThreeXuiClient::client_settings(&user, &identity, true).unwrap();
        assert_eq!(value["id"], identity.vless_uuid.to_string());
        assert_eq!(value["totalGB"], 1000);
        assert!(value["expiryTime"].as_i64().unwrap() > 1_000_000_000_000);
    }

    #[tokio::test]
    async fn traffic_rejects_html_and_null_objects() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let identity = identity();
        let route = format!("/panel/api/inbounds/getClientTraffics/{}", client_email(&identity));
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>login</html>"))
            .mount(&server)
            .await;
        let client = test_client(server.uri());
        assert!(client.traffic(&identity).await.is_err());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"success":true,"obj":null})))
            .mount(&server)
            .await;
        let client = test_client(server.uri());
        assert!(client.traffic(&identity).await.is_err());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "success":true,"obj":{"up":-1,"down":100}
            })))
            .mount(&server)
            .await;
        let client = test_client(server.uri());
        let error = client.traffic(&identity).await.unwrap_err();
        assert!(error.to_string().contains("negative traffic counter"));
    }

    #[tokio::test]
    async fn sole_client_is_disabled_when_delete_is_rejected() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let identity = identity();
        let delete_route = format!("/panel/api/inbounds/1/delClient/{}", identity.vless_uuid);
        let update_route = format!("/panel/api/inbounds/updateClient/{}", identity.vless_uuid);
        Mock::given(method("POST"))
            .and(path(&delete_route))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"success":false,"msg":"no client remained in Inbound"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&update_route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"success":true})))
            .expect(1)
            .mount(&server)
            .await;
        let client = test_client(server.uri());
        client.delete_user(&user(), &identity).await.unwrap();
    }

    #[tokio::test]
    async fn deletion_uses_stable_vless_uuid() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let identity = identity();
        let route = format!("/panel/api/inbounds/1/delClient/{}", identity.vless_uuid);
        Mock::given(method("POST"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"success":true})))
            .expect(1)
            .mount(&server)
            .await;
        let client = test_client(server.uri());
        client.delete_user(&user(), &identity).await.unwrap();
    }
}
