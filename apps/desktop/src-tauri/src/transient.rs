//! Explicit desktop-only ephemeral architecture session.
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use repodna_app::{
    AnalyzeOptions, AppPaths, LocalArchitectureReferenceSession,
    run_local_analysis_with_reference_session,
};
use repodna_core::{
    CancellationToken,
    config::{AnalysisProfile, PrivacyPreset},
};
use repodna_report::apply_privacy;
use serde_json::Value;
use tauri::{State, WebviewWindow};

const MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Inner {
    active: Option<CancellationToken>,
    memo: Option<LocalArchitectureReferenceSession>,
}
#[derive(Default)]
pub(crate) struct Transient(Arc<Mutex<Inner>>);

struct Lease {
    state: Arc<Mutex<Inner>>,
    cancel: CancellationToken,
    memo: Option<LocalArchitectureReferenceSession>,
}

impl Transient {
    fn begin(&self) -> Result<Lease, String> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| "Transient session unavailable.")?;
        if state.active.is_some() {
            return Err("A transient analysis is already running.".into());
        }
        let cancel = CancellationToken::new();
        state.active = Some(cancel.clone());
        Ok(Lease {
            state: Arc::clone(&self.0),
            cancel,
            memo: Some(state.memo.take().unwrap_or_default()),
        })
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.memo = None;
            if let Some(token) = &state.active {
                token.cancel();
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.active = None;
            if !self.cancel.is_cancelled() {
                state.memo = self.memo.take();
            }
        }
    }
}

struct Capped(Vec<u8>);
impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_RESULT_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("Transient result exceeds 8 MiB."));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn main_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Transient analysis is available only to the main desktop window.".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn run_transient_architecture(
    window: WebviewWindow,
    state: State<'_, Transient>,
    directory: String,
) -> Result<Value, String> {
    main_window(&window)?;
    if directory.len() > 4096
        || directory.chars().any(char::is_control)
        || !Path::new(&directory).is_absolute()
    {
        return Err("Choose an absolute local directory.".into());
    }
    #[cfg(windows)]
    if !matches!(
        Path::new(&directory).components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
    ) {
        return Err("Choose a directory on a local drive, not a UNC share.".into());
    }
    let mut lease = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let paths = AppPaths::resolve().map_err(|e| e.to_string())?;
        let mut options = AnalyzeOptions {
            input: directory,
            no_store: true,
            ..Default::default()
        };
        options.config.overrides.profile = Some(AnalysisProfile::ArchitectureOnly);
        let outcome = run_local_analysis_with_reference_session(
            &paths,
            &options,
            Default::default(),
            &lease.cancel,
            lease
                .memo
                .as_mut()
                .ok_or("Transient session unavailable.")?,
        )
        .map_err(|e| e.to_string())?;
        let mut bytes = Capped(Vec::new());
        serde_json::to_writer(
            &mut bytes,
            &apply_privacy(&outcome.dna, PrivacyPreset::Share),
        )
        .map_err(|e| e.to_string())?;
        lease.cancel.check().map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes.0).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) fn clear_transient_architecture(
    window: WebviewWindow,
    state: State<'_, Transient>,
) -> Result<(), String> {
    main_window(&window)?;
    state.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_overlap_and_discards_memo_after_clear() {
        let state = Transient::default();
        let first = state.begin().unwrap();
        assert!(state.begin().is_err());
        state.clear();
        assert!(first.cancel.is_cancelled());
        assert!(state.begin().is_err());
        drop(first);
        assert!(state.0.lock().unwrap().memo.is_none());
        assert!(state.begin().is_ok());
    }

    #[test]
    fn output_cap_refuses_partial_write() {
        let mut out = Capped(vec![0; MAX_RESULT_BYTES - 1]);
        assert!(out.write(&[1, 2]).is_err());
        assert_eq!(out.0.len(), MAX_RESULT_BYTES - 1);
    }
}
