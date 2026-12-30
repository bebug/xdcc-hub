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
mod irclog;
mod livesearch;
mod mdns;
mod members;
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
use std::time::Duration;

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
    // the config file wins; the environment is the fallback (container images)
    let env_auth = webauth::from_env(
        std::env::var("XDCC_HUB_WEB_USER").ok().as_deref(),
        std::env::var("XDCC_HUB_WEB_PASSWORD").ok().as_deref(),
    );
    let web_auth = match cfg.web_auth.as_ref().or(env_auth.as_ref()) {
        Some(w) => Some(
            w.resolve()
                .map_err(anyhow::Error::msg)
                .context("web_auth")?,
        ),
        None => None,
    };
    let state = api::AppState::new(cfg);
    let stopper = state.clone();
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
    // Graceful shutdown on Ctrl-C / SIGTERM (systemd stop, docker stop): stop accepting requests, end
    // the live streams, let short requests finish, keep partial downloads for resume, leave IRC with
    // QUIT and withdraw the mDNS name. A second signal ends the process immediately.
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stop_rx.await;
            })
            .await
    });
    tokio::select! {
        r = &mut server => {
            // the server ended by itself: that is an error
            return r.context("server task")?.context("server stopped");
        }
        sig = shutdown_signal() => tracing::info!("{sig} received: shutting down (press again to force)"),
    }
    tokio::spawn(async {
        let s = shutdown_signal().await;
        tracing::warn!("{s} again: exiting now");
        std::process::exit(130);
    });
    stopper.begin_shutdown();
    let _ = stop_tx.send(());
    if tokio::time::timeout(Duration::from_secs(10), &mut server)
        .await
        .is_err()
    {
        tracing::warn!("open connections did not finish within 10 s: closing them");
        server.abort();
    }
    stopper.finish_shutdown().await;
    if let Some(d) = _mdns {
        let _ = d.shutdown(); // goodbye packets: the name disappears from other devices
    }
    tracing::info!("bye");
    Ok(())
}

/// Wait for Ctrl-C or SIGTERM; returns the name of the signal.
#[cfg(unix)]
async fn shutdown_signal() -> &'static str {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        // cannot install handlers: never resolve (the process then ends the hard way)
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => "SIGTERM",
        _ = int.recv() => "SIGINT",
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> &'static str {
    if tokio::signal::ctrl_c().await.is_err() {
        return std::future::pending().await;
    }
    "Ctrl-C"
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
