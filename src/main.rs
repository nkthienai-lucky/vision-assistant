use tracing::Level;
use vision_assistant::adapters::inbound::http::routes::router;
use vision_assistant::infrastructure::config::Config;

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    let log_level = config.log_level.parse::<Level>().unwrap_or(Level::INFO);
    tracing_subscriber::fmt().with_max_level(log_level).init();

    let address = format!("0.0.0.0:{}", config.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("failed to bind HTTP listener");
    tracing::info!("listening on {}", address);

    axum::serve(listener, router())
        .await
        .expect("HTTP server failed");
}
