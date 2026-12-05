use driver_ws_dispacher::{http_router, legacy_zmq, websocket_router, AppState};
use sqlx::mysql::MySqlPoolOptions;
use std::{env, time::Duration};

fn required(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let value = env::var(name).map_err(|_| format!("{name} is required"))?;
    if value.is_empty() {
        return Err(format!("{name} must not be empty").into());
    }
    Ok(value)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let username = required("DISPATCHER_USERNAME")?;
    let password = required("DISPATCHER_PASSWORD")?;
    if username.contains(':') {
        return Err("DISPATCHER_USERNAME cannot contain ':'".into());
    }
    let pool = MySqlPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&required("DATABASE_URL")?)
        .await?;
    let state = AppState::new(pool, username, password);
    let zmq_bind = env::var("ZMQ_BIND").unwrap_or_else(|_| "tcp://127.0.0.1:5555".into());
    let legacy_socket = if zmq_bind.is_empty() {
        None
    } else {
        let socket = legacy_zmq::bind(&zmq_bind).await?;
        tracing::info!(endpoint = %zmq_bind, "Legacy ZeroMQ listener bound");
        Some(socket)
    };
    let http = tokio::net::TcpListener::bind(
        env::var("HTTP_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into()),
    )
    .await?;
    let ws = tokio::net::TcpListener::bind(
        env::var("WS_BIND").unwrap_or_else(|_| "0.0.0.0:8585".into()),
    )
    .await?;
    tracing::info!(http = %http.local_addr()?, websocket = %ws.local_addr()?, "dispatcher listening");
    let (stop, _) = tokio::sync::watch::channel(false);
    let mut http_stop = stop.subscribe();
    let mut ws_stop = stop.subscribe();
    let connection_shutdown = state.shutdown.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        connection_shutdown.send_replace(true);
        let _ = stop.send(true);
    });
    tokio::try_join!(
        async {
            axum::serve(http, http_router(state.clone()))
                .with_graceful_shutdown(async move {
                    let _ = http_stop.changed().await;
                })
                .await
        },
        async {
            axum::serve(ws, websocket_router(state.clone()))
                .with_graceful_shutdown(async move {
                    let _ = ws_stop.changed().await;
                })
                .await
        },
        legacy_zmq::serve(legacy_socket, state.clone())
    )?;
    Ok(())
}
