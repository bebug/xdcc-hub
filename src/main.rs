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
mod mdns;
mod risk;
mod scan;
mod search;
mod static_files;
mod status;
mod supervisor;
mod tls;
mod transfer;
mod webauth;

use anyhow::{Context, Result};
use std::path::Path;

/// Usage: `xdcc-hub [config.json] [bind-addr]` (defaults: `config.json`, `127.0.0.1:8080`).
#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let mut args = std::env::args().skip(1);
    let cfg_path = args.next().unwrap_or_else(|| "config.json".into());
    let cli_bind = args.next();

    let cfg = config::Config::load(Path::new(&cfg_path))
        .with_context(|| format!("loading {cfg_path}"))?;
    let bind = cli_bind
        .or_else(|| cfg.bind.clone())
        .unwrap_or_else(|| "127.0.0.1:8080".into());
    let mdns_name = cfg.mdns.as_ref().map(|m| m.name.clone());
    let web_auth = match &cfg.web_auth {
        Some(w) => Some(
            w.resolve()
                .map_err(anyhow::Error::msg)
                .context("web_auth")?,
        ),
        None => None,
    };
    let state = api::AppState::new(cfg);
    state.spawn_cleanup();
    let mut app = api::router(state).fallback(static_files::static_handler);
    match &web_auth {
        Some(c) => app = webauth::protect(app, c.clone()),
        None if !is_loopback_bind(&bind) => tracing::warn!(
            "listening on {bind} without a login: everybody on the network can use the app (set web_auth in the config)"
        ),
        None => {}
    }
    let app = api::harden(app);
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    let local = listener.local_addr()?;
    tracing::info!("listening on http://{local}");
    // keep the responder alive for the whole run
    let _mdns = match mdns_name {
        Some(name) => {
            if local.ip().is_loopback() {
                tracing::warn!(
                    "mdns is configured but the server only listens on {local}: other devices cannot connect (use bind 0.0.0.0:{})",
                    local.port()
                );
            }
            Some(mdns::announce(&name, local.port())?)
        }
        None => None,
    };
    axum::serve(listener, app).await?;
    Ok(())
}

/// Does `bind` (`ip:port`) only accept connections from this machine?
fn is_loopback_bind(bind: &str) -> bool {
    bind.parse::<std::net::SocketAddr>()
        .is_ok_and(|a| a.ip().is_loopback())
}

#[cfg(test)]
mod tests {
    #[test]
    fn loopback_detection() {
        assert!(super::is_loopback_bind("127.0.0.1:8080"));
        assert!(super::is_loopback_bind("[::1]:8080"));
        assert!(!super::is_loopback_bind("0.0.0.0:8080"));
        assert!(!super::is_loopback_bind("192.168.1.8:8080"));
    }
}
