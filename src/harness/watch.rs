//! Config hot-reload: watch the config directory and ask the host to
//! re-run the config (in a fresh VM) after a short debounce.

use crate::harness::front::HostCmd;
use crate::harness::host::{ConfigSource, HostOptions};
use notify::{RecursiveMode, Watcher as _};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

pub struct Watcher {
    _inner: notify::RecommendedWatcher,
}

fn relevant(p: &std::path::Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("lua" | "luau" | "toml")
    )
}

pub fn start(opts: &HostOptions, tx: UnboundedSender<HostCmd>) -> Option<Watcher> {
    if !matches!(opts.config, ConfigSource::File(_)) {
        return None;
    }
    let (raw_tx, raw_rx) = std::sync::mpsc::channel::<()>();
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res {
            if !ev.kind.is_access() && ev.paths.iter().any(|p| relevant(p)) {
                let _ = raw_tx.send(());
            }
        }
    })
    .ok()?;
    w.watch(&opts.config_dir, RecursiveMode::Recursive).ok()?;
    std::thread::Builder::new()
        .name("clanker-watch".into())
        .spawn(move || {
            while raw_rx.recv().is_ok() {
                // Debounce: editors write in several steps.
                while raw_rx.recv_timeout(Duration::from_millis(250)).is_ok() {}
                if tx.send(HostCmd::Reload).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(Watcher { _inner: w })
}
