use clap::Parser;
use dashmap::DashMap;
use jsonwebtoken::{DecodingKey, EncodingKey};
use server::auth::oidc::build_oidc_client;
use server::config::init_config;
use server::db::sqlite_check::SqliteCheckRepository;
use server::db::sqlite_incident::SqliteIncidentRepository;
use server::db::sqlite_monitor::SqliteMonitorRepository;
use server::db::sqlite_monitor_notification::SqliteMonitorNotificationRepository;
use server::db::sqlite_notification_channel::SqliteNotificationChannelRepository;
use server::db::sqlite_status_page_monitor::SqliteStatusPageMonitorRepository;
use server::db::sqlite_status_pages::SqliteStatusPageRepository;
use server::db::sqlite_user::SqliteUserRepository;
use server::monitor::engine::{EngineHandle, MonitorEngine};
use server::sweeper::run_sweeper;
use server::{AppState, build_router};
use shared::models::MonitorStats;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::info;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(
    author = "Kostiantyn Hantsov",
    version,
    about = "Flatline - A simple uptime monitoring service"
)]
struct Args {
    #[arg(
        short,
        long,
        value_name = "ADDRESS",
        help = "Address to listen on",
        default_value = "0.0.0.0:3000"
    )]
    address: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();

    // Log level is controlled at runtime via RUST_LOG (e.g. `RUST_LOG=debug`,
    // or per-target `RUST_LOG=info,server=debug`). Defaults to `info`.
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    // Log output format is controlled at runtime via LOG_FORMAT:
    // `json` for structured logs, anything else (default) for human-readable.
    let builder = tracing_subscriber::fmt().with_env_filter(env_filter);
    match std::env::var("LOG_FORMAT").as_deref() {
        Ok("json") => builder.json().init(),
        _ => builder.init(),
    }

    let args = Args::parse();

    let config = init_config();

    let opts = SqliteConnectOptions::from_str(&config.database_url)?
        .create_if_missing(true)
        .pragma("foreign_keys", "ON")
        // WAL, not the `delete` default. In delete mode every write
        // transaction creates a rollback journal, fsyncs it, writes the
        // database, fsyncs that, then unlinks the journal and fsyncs the
        // directory — and readers block writers throughout. This service
        // writes a row per check and reads constantly from the API and the
        // status pages, which is the workload WAL exists for: readers no
        // longer block the writer, and a commit appends instead of
        // round-tripping a journal file.
        .journal_mode(SqliteJournalMode::Wal)
        // NORMAL rather than FULL, which is the usual companion to WAL: the
        // WAL is fsynced at checkpoints rather than on every commit. The
        // exposure is losing the most recent transactions on power loss — not
        // corruption — and for latency samples that is an easy trade. FULL
        // would put an fsync back on every check and undo most of the gain.
        .synchronous(SqliteSynchronous::Normal)
        // Caps the WAL file on disk at 16 MB.
        //
        // Needed because a WAL does **not** shrink on its own. Auto-checkpoint
        // copies frames back into the database and resets the WAL to write
        // from the start again, but it reuses the space rather than returning
        // it — so the file parks at its high-water mark for the life of the
        // process. Migrating the index over the whole table in one transaction
        // set that mark at 116 MB, and it stayed there: 116 MB of disk, and
        // slower reads, since every reader consults the WAL index before the
        // main file.
        //
        // With a limit, each checkpoint trims anything above it. 16 MB is
        // comfortably more than this service's ordinary write volume — a row
        // per check — so the limit only bites after something unusual, which
        // is exactly when it should.
        .pragma("journal_size_limit", "16777216");
    let pool = SqlitePool::connect_with(opts).await?;
    sqlx::migrate!("../../migrations").run(&pool).await?;
    info!("Database migrations applied");

    let http_client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let oidc_client = Arc::new(
        build_oidc_client(
            &config.oauth_issuer_url,
            &config.oauth_client_id,
            &config.oauth_client_secret,
            &config.oauth_redirect_url,
        )
        .await?,
    );

    let jwt_encoding_key = Arc::new(EncodingKey::from_secret(config.jwt_secret.as_bytes()));
    let jwt_decoding_key = Arc::new(DecodingKey::from_secret(config.jwt_secret.as_bytes()));

    let (event_tx, _) = broadcast::channel(256);
    let engine_handle = EngineHandle::new();
    let state = AppState {
        config,
        monitors: Arc::new(SqliteMonitorRepository { pool: pool.clone() }),
        status_pages: Arc::new(SqliteStatusPageRepository { pool: pool.clone() }),
        status_page_monitors: Arc::new(SqliteStatusPageMonitorRepository { pool: pool.clone() }),
        checks: Arc::new(SqliteCheckRepository { pool: pool.clone() }),
        incidents: Arc::new(SqliteIncidentRepository { pool: pool.clone() }),
        notification_channels: Arc::new(SqliteNotificationChannelRepository { pool: pool.clone() }),
        monitor_notifications: Arc::new(SqliteMonitorNotificationRepository { pool: pool.clone() }),
        users: Arc::new(SqliteUserRepository { pool: pool.clone() }),
        engine: engine_handle.clone(),
        stats: Arc::new(DashMap::<Uuid, MonitorStats>::new()),
        event_tx,
        oidc_client,
        http_client,
        jwt_encoding_key,
        jwt_decoding_key,
    };

    let mut engine = MonitorEngine::new(state.clone(), engine_handle);
    engine.start().await?;

    tokio::spawn(run_sweeper(state.clone()));

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&args.address).await?;
    info!("Server running on http://{}", args.address);
    info!("Swagger UI available at http://{}/docs", args.address);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}
