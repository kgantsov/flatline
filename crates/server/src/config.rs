#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub oauth_issuer_url: String,
    pub oauth_client_id: String,
    pub oauth_client_secret: String,
    pub oauth_redirect_url: String,
    pub jwt_secret: String,
    pub sweep_interval_seconds: u64,
    /// How often a monitor's 7/30/90-day statistics are recomputed.
    ///
    /// They used to be recomputed after **every check**, which is where this
    /// service's CPU went: six aggregates per check, the largest a percentile
    /// over the whole 90-day window — and `latency_percentiles` sorts by
    /// `response_time_ms`, which no index covers, so SQLite sorts every
    /// matching row in a temp B-tree. At 30-second checks that window holds
    /// ~260,000 rows per monitor, sorted ~15 times a minute across ten
    /// monitors. Measured at 18% of a core, continuously, for ten sites.
    ///
    /// Nothing is lost by spacing it out: a 90-day uptime percentage does not
    /// meaningfully move between two checks thirty seconds apart. The one
    /// change that *is* discontinuous — a monitor going up or down — refreshes
    /// immediately regardless of this interval.
    pub stats_interval_seconds: u64,
    pub monitor_checks_retention_days: u64,
}

// parse env variables and init Config
pub fn init_config() -> Config {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite:flatline.db".to_string());
    let oauth_issuer_url = std::env::var("OAUTH_ISSUER_URL").expect("OAUTH_ISSUER_URL must be set");
    let oauth_client_id = std::env::var("OAUTH_CLIENT_ID").expect("OAUTH_CLIENT_ID must be set");
    let oauth_client_secret =
        std::env::var("OAUTH_CLIENT_SECRET").expect("OAUTH_CLIENT_SECRET must be set");
    let oauth_redirect_url =
        std::env::var("OAUTH_REDIRECT_URL").expect("OAUTH_REDIRECT_URL must be set");
    let jwt_secret = std::env::var("JWT_SECRET").expect("JWT_SECRET must be set");
    let sweep_interval_seconds = std::env::var("SWEEP_INTERVAL_SECONDS")
        .unwrap_or_else(|_| "60".to_string())
        .parse()
        .expect("SWEEP_INTERVAL_SECONDS must be a valid integer");

    let stats_interval_seconds = std::env::var("STATS_INTERVAL_SECONDS")
        .unwrap_or_else(|_| "300".to_string())
        .parse()
        .expect("STATS_INTERVAL_SECONDS must be a valid integer");

    let monitor_checks_retention_days = std::env::var("MONITOR_CHECKS_RETENTION_DAYS")
        .unwrap_or_else(|_| "90".to_string())
        .parse()
        .expect("CHECKS_RETENTION_DAYS must be a valid integer");

    Config {
        database_url,
        oauth_issuer_url,
        oauth_client_id,
        oauth_client_secret,
        oauth_redirect_url,
        jwt_secret,
        sweep_interval_seconds,
        stats_interval_seconds,
        monitor_checks_retention_days,
    }
}
