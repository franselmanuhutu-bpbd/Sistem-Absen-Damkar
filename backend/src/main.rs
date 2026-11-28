use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use tower_http::cors::CorsLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use bpbd_api::{appstate::Appstate, config::Config, db, routes, services};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "bpbd_api=debug,tower_http=info".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let args: Vec<String> = std::env::args().collect();
    let config = Config::load();
    tracing::info!("Configuration loaded.");

    let pool = match db::create_pool(&config.database_url).await {
        Ok(p) => {
            tracing::info!("Connected to PostgreSQL database pool successfully.");
            p
        }
        Err(e) => {
            tracing::warn!("Could not connect to PostgreSQL on startup: {e}");
            tracing::info!("Falling back to lazy pool initialization.");
            let options = db::get_connect_options(&config.database_url)?;
            db::get_pool_options().connect_lazy_with(options)
        }
    };

    if db::should_init_db(&args) {
        tracing::info!("--init-db flag detected. Initializing database schema...");
        db::init_database(&pool).await?;
    } else {
        tracing::info!("--init-db flag not provided; skipping database initialization.");
    }

    // Spawn automated 7-day SQL backup scheduler
    let bg_pool = pool.clone();
    let bg_backup_dir = PathBuf::from(&config.backup_dir);
    tokio::spawn(async move {
        db::backup::start_backup_scheduler(bg_pool, bg_backup_dir).await;
    });

    let cors = CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::mirror_request())
        .allow_credentials(true)
        .allow_methods(tower_http::cors::AllowMethods::mirror_request())
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request());

    let redis = if config.mini_redis_enabled {
        let redis_service = services::MiniRedisService::new();
        if let Ok(pong) = redis_service.ping().await {
            tracing::info!("In-node mini-redis cache initialized: {pong}");
        }
        Some(Arc::new(redis_service))
    } else {
        tracing::info!("MINI_REDIS_ENABLED=false. Running without in-node cache.");
        None
    };

    let app_state = Appstate::new(pool.clone(), config.clone(), redis);

    let trace_layer = tower_http::trace::TraceLayer::new_for_http()
        .make_span_with(tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO))
        .on_request(tower_http::trace::DefaultOnRequest::new().level(tracing::Level::INFO))
        .on_response(tower_http::trace::DefaultOnResponse::new().level(tracing::Level::INFO))
        .on_failure(tower_http::trace::DefaultOnFailure::new().level(tracing::Level::ERROR));

    let app = routes::build_router(app_state)
        .layer(trace_layer)
        .layer(cors)
        .layer(Extension(pool));

    let addr = SocketAddr::from(([0, 0, 0, 0], config.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("Server listening on http://{}", addr);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}
