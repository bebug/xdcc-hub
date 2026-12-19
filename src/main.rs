#![allow(dead_code)]

mod accounts;
mod api;
mod auth;
mod backoff;
mod cleanup;
mod client;
mod config;
mod dcc;
mod files;
mod irc;
mod livesearch;
mod search;
mod static_files;
mod status;
mod supervisor;
mod tls;
mod transfer;

use anyhow::{Context, Result};
use std::path::Path;

/// Usage: `xdcc-hub [config.json] [bind-addr]` (defaults: `config.json`, `127.0.0.1:8080`).
#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let mut args = std::env::args().skip(1);
    let cfg_path = args.next().unwrap_or_else(|| "config.json".into());
    let bind = args.next().unwrap_or_else(|| "127.0.0.1:8080".into());

    let cfg = config::Config::load(Path::new(&cfg_path))
        .with_context(|| format!("loading {cfg_path}"))?;
    let state = api::AppState::new(cfg);
    state.spawn_cleanup();
    let app = api::router(state).fallback(static_files::static_handler);
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}
