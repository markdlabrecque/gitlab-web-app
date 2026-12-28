//! The background thread that keeps the index in sync.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::gitlab::{self, Client};
use crate::{sync, token, App};

const SYNC_EVERY: Duration = Duration::from_secs(5 * 60);
const REPORT_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Request {
    Sync,
    FullSync,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// No GitLab address or token yet.
    Setup,
    #[default]
    Syncing,
    Idle,
    Offline,
    Failed,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub phase: Phase,
    pub message: String,
    pub items: usize,
}

/// Bumped when the settings change, which abandons a running sync.
#[derive(Default)]
pub struct Epoch(AtomicU64);

impl Epoch {
    pub fn bump(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub fn run(app: AppHandle, requests: Receiver<Request>) {
    let mut request = Request::Sync;
    loop {
        sync_once(&app, request);
        request = match requests.recv_timeout(SYNC_EVERY) {
            Ok(first) => {
                // One sync answers all requests that queued up.
                let full = std::iter::once(first)
                    .chain(requests.try_iter())
                    .any(|request| request == Request::FullSync);
                if full {
                    Request::FullSync
                } else {
                    Request::Sync
                }
            }
            Err(RecvTimeoutError::Timeout) => Request::Sync,
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

fn sync_once(app: &AppHandle, request: Request) {
    let state = app.state::<App>();
    let epoch = state.epoch.get();
    let Some(gitlab) = state.gitlab() else {
        return report(app, Phase::Setup, "");
    };
    let secret = match token::load(&gitlab) {
        Ok(Some(secret)) => secret,
        Ok(None) => return report(app, Phase::Setup, ""),
        Err(error) => return report(app, Phase::Failed, &error),
    };
    if let Err(error) = state.data.claim_for(&gitlab) {
        return report(app, Phase::Failed, &error.to_string());
    }

    report(app, Phase::Syncing, "");
    let client = Client::new(&gitlab, &secret, || state.epoch.get() != epoch);
    let last_report = std::cell::Cell::new(Instant::now());
    let progress = || {
        if last_report.get().elapsed() >= REPORT_EVERY {
            last_report.set(Instant::now());
            report(app, Phase::Syncing, "");
        }
    };
    let result = sync::sync(
        &state.data,
        &client,
        request == Request::FullSync,
        &progress,
    );
    match result {
        Ok(()) => report(app, Phase::Idle, ""),
        // The settings changed; their own sync is next in the queue.
        Err(sync::Error::GitLab(gitlab::Error::Cancelled)) => {}
        Err(error @ sync::Error::GitLab(gitlab::Error::Offline(_))) => {
            report(app, Phase::Offline, &error.to_string())
        }
        Err(error) => report(app, Phase::Failed, &error.to_string()),
    }
}

fn report(app: &AppHandle, phase: Phase, message: &str) {
    let state = app.state::<App>();
    let status = Status {
        phase,
        message: message.to_owned(),
        items: state.data.index.read().map_or(0, |index| index.len()),
    };
    *state.status.lock().unwrap() = status.clone();
    if let Err(error) = app.emit_to("palette", "status", status) {
        eprintln!("{error}");
    }
}
