#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use chrono::Utc;
    use http_body_util::BodyExt;
    use jsonwebtoken::{DecodingKey, EncodingKey, Header, encode};
    use openidconnect::{
        ClientId, ClientSecret, RedirectUrl,
        core::{CoreClient, CoreProviderMetadata},
    };
    use server::auth::SessionClaims;
    use server::auth::oidc::OidcClient;
    use server::config::Config;
    use server::db::{
        CheckRepository, IncidentRepository, MonitorNotificationRepository, MonitorRepository,
        NotificationChannelRepository, StatusPageMonitorRepository, StatusPageRepository,
        UserRepository,
    };
    use server::error::ApiError;
    use server::{AppState, build_router};
    use shared::api::{
        AddStatusPageMonitorRequest, CreateMonitorCheckRequest, CreateMonitorNotificationRequest,
        CreateMonitorRequest, CreateNotificationChannelRequest, CreateStatusPageRequest,
        UpdateMonitorRequest, UpdateNotificationChannelRequest, UpdateStatusPageRequest,
    };
    use shared::models::{
        Incident, LatencyPercentiles, Monitor, MonitorCheck, MonitorNotification,
        NotificationChannel, StatusPage, StatusPageMonitor, User,
    };
    use std::sync::Arc;
    use tower::ServiceExt; // for `oneshot`
    use uuid::Uuid;

    use mockall::mock;

    mock! {
        pub MonitorRepo {}

        #[async_trait::async_trait]
        impl MonitorRepository for MonitorRepo {
            async fn create(&self, input: CreateMonitorRequest) -> Result<Monitor, ApiError>;
            async fn list(&self) -> Result<Vec<Monitor>, ApiError>;
            async fn get(&self, id: Uuid) -> Result<Monitor, ApiError>;
            async fn update(&self, id: Uuid, input: UpdateMonitorRequest) -> Result<Monitor, ApiError>;
            async fn delete(&self, id: Uuid) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub CheckRepo {}

        #[async_trait::async_trait]
        impl CheckRepository for CheckRepo {
            async fn create(&self, check: CreateMonitorCheckRequest) -> Result<MonitorCheck, ApiError>;
            async fn list_for_monitor(&self, monitor_id: Uuid, limit: i64, before: Option<chrono::DateTime<Utc>>) -> Result<Vec<MonitorCheck>, ApiError>;
            async fn delete_old_checks(&self, before: chrono::DateTime<Utc>) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub IncidentRepo {}

        #[async_trait::async_trait]
        impl IncidentRepository for IncidentRepo {
            async fn open(&self, monitor_id: Uuid, started_at: chrono::DateTime<Utc>) -> Result<Incident, ApiError>;
            async fn resolve(&self, id: Uuid, resolved_at: chrono::DateTime<Utc>) -> Result<Incident, ApiError>;
            async fn get_open_for_monitor(&self, monitor_id: Uuid) -> Result<Option<Incident>, ApiError>;
            async fn list_for_monitor(&self, monitor_id: Uuid, limit: i64, before: Option<chrono::DateTime<Utc>>) -> Result<Vec<Incident>, ApiError>;
            async fn uptime_percentage(&self, monitor_id: Uuid, monitor_created_at: chrono::DateTime<Utc>, window_start: chrono::DateTime<Utc>) -> Result<Option<(f64, u64)>, ApiError>;
            async fn latency_percentiles(&self, monitor_id: Uuid, window_start: chrono::DateTime<Utc>) -> Result<Option<LatencyPercentiles>, ApiError>;
        }
    }

    mock! {
        pub NotificationChannelRepo {}

        #[async_trait::async_trait]
        impl NotificationChannelRepository for NotificationChannelRepo {
            async fn create(&self, input: CreateNotificationChannelRequest) -> Result<NotificationChannel, ApiError>;
            async fn list(&self) -> Result<Vec<NotificationChannel>, ApiError>;
            async fn get(&self, id: Uuid) -> Result<NotificationChannel, ApiError>;
            async fn update(&self, id: Uuid, input: UpdateNotificationChannelRequest) -> Result<NotificationChannel, ApiError>;
            async fn delete(&self, id: Uuid) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub MonitorNotificationRepo {}

        #[async_trait::async_trait]
        impl MonitorNotificationRepository for MonitorNotificationRepo {
            async fn create(&self, monitor_id: Uuid, input: CreateMonitorNotificationRequest) -> Result<MonitorNotification, ApiError>;
            async fn list_for_monitor(&self, monitor_id: Uuid) -> Result<Vec<MonitorNotification>, ApiError>;
            async fn delete(&self, monitor_id: Uuid, channel_id: Uuid) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub UserRepo {}

        #[async_trait::async_trait]
        impl UserRepository for UserRepo {
            async fn find_by_sub(&self, sub: &str) -> Result<Option<User>, ApiError>;
            async fn find_by_id(&self, id: Uuid) -> Result<Option<User>, ApiError>;
            async fn count(&self) -> Result<i64, ApiError>;
            async fn create(&self, user: &User) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub StatusPageRepo {}

        #[async_trait::async_trait]
        impl StatusPageRepository for StatusPageRepo {
            async fn create(&self, req: CreateStatusPageRequest) -> Result<StatusPage, ApiError>;
            async fn list(&self) -> Result<Vec<StatusPage>, ApiError>;
            async fn get(&self, id: Uuid) -> Result<StatusPage, ApiError>;
            async fn get_by_slug(&self, slug: &str) -> Result<StatusPage, ApiError>;
            async fn update(&self, id: Uuid, req: UpdateStatusPageRequest) -> Result<StatusPage, ApiError>;
            async fn delete(&self, id: Uuid) -> Result<(), ApiError>;
        }
    }

    mock! {
        pub StatusPageMonitorRepo {}

        #[async_trait::async_trait]
        impl StatusPageMonitorRepository for StatusPageMonitorRepo {
            async fn add(&self, status_page_id: Uuid, req: AddStatusPageMonitorRequest) -> Result<StatusPageMonitor, ApiError>;
            async fn list_for_page(&self, status_page_id: Uuid) -> Result<Vec<StatusPageMonitor>, ApiError>;
            async fn remove(&self, status_page_id: Uuid, monitor_id: Uuid) -> Result<(), ApiError>;
        }
    }

    const TEST_JWT_SECRET: &[u8] = b"jwt_secret";

    fn fake_oidc_client() -> Arc<OidcClient> {
        let metadata: CoreProviderMetadata = serde_json::from_value(serde_json::json!({
            "issuer": "https://example.com",
            "authorization_endpoint": "https://example.com/authorize",
            "jwks_uri": "https://example.com/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"]
        }))
        .unwrap();

        Arc::new(
            CoreClient::from_provider_metadata(
                metadata,
                ClientId::new("test".to_string()),
                Some(ClientSecret::new("test".to_string())),
            )
            .set_redirect_uri(
                RedirectUrl::new("https://example.com/callback".to_string()).unwrap(),
            ),
        )
    }

    fn session_cookie() -> String {
        let claims = SessionClaims {
            sub: Uuid::now_v7().to_string(),
            exp: 9_999_999_999,
        };
        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(TEST_JWT_SECRET),
        )
        .unwrap();
        format!("session={token}")
    }

    fn test_app(
        monitors_mock: MockMonitorRepo,
        checks_mock: MockCheckRepo,
        incidents_mock: MockIncidentRepo,
    ) -> axum::Router {
        build_router(AppState {
            config: Config {
                database_url: String::from("sqlite::memory:"),
                oauth_issuer_url: String::from("https://example.com"),
                oauth_client_id: String::from("oauth_client_id"),
                oauth_client_secret: String::from("oauth_client_secret"),
                oauth_redirect_url: String::from("https://example.com/callback"),
                jwt_secret: String::from("jwt_secret"),
                sweep_interval_seconds: 60,
                stats_interval_seconds: 300,
                monitor_checks_retention_days: 180,
            },
            monitors: Arc::new(monitors_mock),
            status_pages: Arc::new(MockStatusPageRepo::new()),
            status_page_monitors: Arc::new(MockStatusPageMonitorRepo::new()),
            checks: Arc::new(checks_mock),
            incidents: Arc::new(incidents_mock),
            notification_channels: Arc::new(MockNotificationChannelRepo::new()),
            monitor_notifications: Arc::new(MockMonitorNotificationRepo::new()),
            users: Arc::new(MockUserRepo::new()),
            engine: server::monitor::engine::EngineHandle::new(),
            event_tx: tokio::sync::broadcast::channel(1).0,
            stats: Arc::new(dashmap::DashMap::new()),
            oidc_client: fake_oidc_client(),
            http_client: reqwest::Client::new(),
            jwt_encoding_key: Arc::new(EncodingKey::from_secret(TEST_JWT_SECRET)),
            jwt_decoding_key: Arc::new(DecodingKey::from_secret(TEST_JWT_SECRET)),
        })
    }

    #[tokio::test]
    async fn create_monitor_returns_201() {
        let mut mock = MockMonitorRepo::new();

        mock.expect_create().once().returning(|input| {
            let now = Utc::now();
            Ok(Monitor {
                id: Uuid::now_v7(),
                name: input.name,
                config: input.config,
                interval: input.interval,
                timeout: input.timeout,
                retries: input.retries,
                enabled: input.enabled.unwrap_or(true),
                created_at: now,
                updated_at: now,
            })
        });

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .returning(|_, _, _| Ok(vec![]));

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_uptime_percentage()
            .returning(|_, _, _| Ok(None));
        incidents_mock
            .expect_latency_percentiles()
            .returning(|_, _| Ok(None));

        let app = test_app(mock, checks_mock, incidents_mock);

        let body = serde_json::json!({
            "name": "My Site",
            "config": { "type": "http", "url": "https://example.com" },
            "interval": 60,
            "retries": 3,
            "timeout": 10,
        });

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/monitors")
                    .header("content-type", "application/json")
                    .header("cookie", session_cookie())
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::CREATED);

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let monitor: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(monitor["name"], "My Site");
        assert_eq!(monitor["config"]["type"], "http");
        assert_eq!(monitor["config"]["url"], "https://example.com");
    }

    #[tokio::test]
    async fn create_monitor_rejects_missing_fields() {
        let mock = MockMonitorRepo::new(); // no expectations — repo won't be called

        let body = serde_json::json!({
            "name": "My Site",
            "config": { "type": "http", "url": "https://example.com" },
            // missing interval and timeout
        });

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/monitors")
                    .header("content-type", "application/json")
                    .header("cookie", session_cookie())
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    // helper to build a Monitor with sensible defaults
    fn make_monitor(id: Uuid, name: &str) -> Monitor {
        use shared::models::MonitorConfig;
        let now = Utc::now();
        Monitor {
            id,
            name: name.to_string(),
            config: MonitorConfig::Http {
                url: "https://example.com".to_string(),
                method: None,
                expected_status: None,
                headers: None,
                body: None,
            },
            interval: 60,
            timeout: 10,
            retries: 3,
            enabled: true,
            created_at: now,
            updated_at: now,
        }
    }

    // --- list ---

    #[tokio::test]
    async fn list_monitors_returns_200() {
        let mut mock = MockMonitorRepo::new();
        let monitors = vec![
            make_monitor(Uuid::now_v7(), "Site A"),
            make_monitor(Uuid::now_v7(), "Site B"),
        ];
        mock.expect_list()
            .once()
            .returning(move || Ok(monitors.clone()));

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .times(2)
            .returning(|_, _, _| Ok(vec![]));

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_get_open_for_monitor()
            .times(2)
            .returning(|_| Ok(None));

        let response = test_app(mock, checks_mock, incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/v1/monitors")
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.as_array().unwrap().len(), 2);
        assert_eq!(body[0]["name"], "Site A");
        assert_eq!(body[1]["name"], "Site B");
    }

    // --- get ---

    #[tokio::test]
    async fn get_monitor_returns_200() {
        let id = Uuid::now_v7();
        let monitor = make_monitor(id, "My Site");

        let mut mock = MockMonitorRepo::new();
        mock.expect_get()
            .withf(move |arg_id| *arg_id == id)
            .once()
            .returning(move |_| Ok(monitor.clone()));

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["name"], "My Site");
        assert_eq!(body["id"], id.to_string());
    }

    #[tokio::test]
    async fn get_monitor_returns_404_when_not_found() {
        let id = Uuid::now_v7();

        let mut mock = MockMonitorRepo::new();
        mock.expect_get()
            .once()
            .returning(move |_| Err(ApiError::NotFound(format!("monitor {id} not found"))));

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // --- update ---

    #[tokio::test]
    async fn update_monitor_returns_200() {
        let id = Uuid::now_v7();
        let updated = make_monitor(id, "Updated Name");

        let mut mock = MockMonitorRepo::new();
        mock.expect_update()
            .withf(move |arg_id, _| *arg_id == id)
            .once()
            .returning(move |_, _| Ok(updated.clone()));

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .returning(|_, _, _| Ok(vec![]));

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_uptime_percentage()
            .returning(|_, _, _| Ok(None));
        incidents_mock
            .expect_latency_percentiles()
            .returning(|_, _| Ok(None));

        let body = serde_json::json!({ "name": "Updated Name" });

        let response = test_app(mock, checks_mock, incidents_mock)
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("content-type", "application/json")
                    .header("cookie", session_cookie())
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["name"], "Updated Name");
    }

    #[tokio::test]
    async fn update_monitor_returns_404_when_not_found() {
        let id = Uuid::now_v7();

        let mut mock = MockMonitorRepo::new();
        mock.expect_update()
            .once()
            .returning(move |_, _| Err(ApiError::NotFound(format!("monitor {id} not found"))));

        let body = serde_json::json!({ "name": "Updated Name" });

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("content-type", "application/json")
                    .header("cookie", session_cookie())
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // --- checks ---

    fn make_check(monitor_id: Uuid) -> MonitorCheck {
        use shared::models::MonitorCheckStatus;
        MonitorCheck {
            id: Uuid::now_v7(),
            monitor_id,
            status: MonitorCheckStatus::Up,
            status_code: Some(200),
            response_time_ms: 42,
            error_message: None,
            checked_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn get_monitor_checks_returns_200_with_results() {
        let monitor_id = Uuid::now_v7();
        let checks = vec![make_check(monitor_id), make_check(monitor_id)];

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 25 && before.is_none())
            .once()
            .returning(move |_, _, _| Ok(checks.clone()));

        let response = test_app(MockMonitorRepo::new(), checks_mock, MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/checks"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.as_array().unwrap().len(), 2);
        assert_eq!(body[0]["monitor_id"], monitor_id.to_string());
    }

    #[tokio::test]
    async fn get_monitor_checks_passes_limit_param() {
        let monitor_id = Uuid::now_v7();

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 10 && before.is_none())
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), checks_mock, MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/checks?limit=10"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn get_monitor_checks_passes_before_param() {
        let monitor_id = Uuid::now_v7();
        let before_ts = "2026-06-04T12:00:00Z";
        let before_dt = chrono::DateTime::parse_from_rfc3339(before_ts)
            .unwrap()
            .with_timezone(&Utc);

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .withf(move |id, _, before| *id == monitor_id && *before == Some(before_dt))
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), checks_mock, MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/api/v1/monitors/{monitor_id}/checks?before={before_ts}"
                    ))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn get_monitor_checks_clamps_limit_to_100() {
        let monitor_id = Uuid::now_v7();

        let mut checks_mock = MockCheckRepo::new();
        checks_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 100 && before.is_none())
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), checks_mock, MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/checks?limit=500"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    // --- incidents ---

    fn make_incident(monitor_id: Uuid) -> shared::models::Incident {
        shared::models::Incident {
            id: Uuid::now_v7(),
            monitor_id,
            started_at: Utc::now(),
            resolved_at: None,
        }
    }

    #[tokio::test]
    async fn get_monitor_incidents_returns_200_with_results() {
        let monitor_id = Uuid::now_v7();
        let incidents = vec![make_incident(monitor_id), make_incident(monitor_id)];

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 25 && before.is_none())
            .once()
            .returning(move |_, _, _| Ok(incidents.clone()));

        let response = test_app(MockMonitorRepo::new(), MockCheckRepo::new(), incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/incidents"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.as_array().unwrap().len(), 2);
        assert_eq!(body[0]["monitor_id"], monitor_id.to_string());
    }

    #[tokio::test]
    async fn get_monitor_incidents_returns_empty_list() {
        let monitor_id = Uuid::now_v7();

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_list_for_monitor()
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), MockCheckRepo::new(), incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/incidents"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn get_monitor_incidents_passes_limit_param() {
        let monitor_id = Uuid::now_v7();

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 10 && before.is_none())
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), MockCheckRepo::new(), incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/incidents?limit=10"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn get_monitor_incidents_clamps_limit_to_100() {
        let monitor_id = Uuid::now_v7();

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_list_for_monitor()
            .withf(move |id, limit, before| *id == monitor_id && *limit == 100 && before.is_none())
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), MockCheckRepo::new(), incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/monitors/{monitor_id}/incidents?limit=500"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn get_monitor_incidents_passes_before_param() {
        let monitor_id = Uuid::now_v7();
        let before_ts = "2026-06-04T12:00:00Z";
        let before_dt = chrono::DateTime::parse_from_rfc3339(before_ts)
            .unwrap()
            .with_timezone(&Utc);

        let mut incidents_mock = MockIncidentRepo::new();
        incidents_mock
            .expect_list_for_monitor()
            .withf(move |id, _, before| *id == monitor_id && *before == Some(before_dt))
            .once()
            .returning(|_, _, _| Ok(vec![]));

        let response = test_app(MockMonitorRepo::new(), MockCheckRepo::new(), incidents_mock)
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/api/v1/monitors/{monitor_id}/incidents?before={before_ts}"
                    ))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    // --- delete ---

    #[tokio::test]
    async fn delete_monitor_returns_204() {
        let id = Uuid::now_v7();

        let mut mock = MockMonitorRepo::new();
        mock.expect_delete()
            .withf(move |arg_id| *arg_id == id)
            .once()
            .returning(|_| Ok(()));

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn delete_monitor_returns_404_when_not_found() {
        let id = Uuid::now_v7();

        let mut mock = MockMonitorRepo::new();
        mock.expect_delete()
            .once()
            .returning(move |_| Err(ApiError::NotFound(format!("monitor {id} not found"))));

        let response = test_app(mock, MockCheckRepo::new(), MockIncidentRepo::new())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/monitors/{id}"))
                    .header("cookie", session_cookie())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
