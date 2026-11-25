use std::path::Path;

use super::effects::restore_display_state;
use super::state::{MonitorState, SharedMonitorState, lock_state};
use crate::logging;
use crate::recovery_state::{self, RecoveryStateData};

fn recovery_state_data(state: &MonitorState) -> RecoveryStateData {
    RecoveryStateData {
        internal_display_state: state.internal_display_state,
        external_display_state: state.external_display_state.clone(),
        keyboard_backlight_state: state.keyboard_backlight_state,
    }
}

fn persist_recovery_state_data(
    recovery_state: &RecoveryStateData,
    recovery_cache_dir: &Path,
) -> bool {
    if recovery_state.internal_display_state.is_some()
        || recovery_state.external_display_state.is_some()
        || recovery_state.keyboard_backlight_state.is_some()
    {
        if let Err(error) = recovery_state::save(recovery_cache_dir, recovery_state) {
            logging::error!("failed to persist recovery state: {error}");
            return false;
        }
    } else {
        if let Err(error) = recovery_state::clear(recovery_cache_dir) {
            logging::error!("failed to clear recovery state: {error}");
            return false;
        }
    }
    true
}

pub(super) fn persist_recovery_state(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
) -> bool {
    let recovery_state = recovery_state_data(&lock_state(shared_state));
    write_recovery_state(shared_state, recovery_cache_dir, recovery_state)
}

pub(super) fn persist_changed_recovery_state(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
) {
    let state = lock_state(shared_state);
    let snapshot = recovery_state_data(&state);
    if state.persisted_recovery.as_ref() != Some(&snapshot) {
        drop(state);
        write_recovery_state(shared_state, recovery_cache_dir, snapshot);
    }
}

fn write_recovery_state(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
    recovery_state: RecoveryStateData,
) -> bool {
    let saved = persist_recovery_state_data(&recovery_state, recovery_cache_dir);
    lock_state(shared_state).persisted_recovery = saved.then_some(recovery_state);
    saved
}

pub(super) fn recover_state_if_needed(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
) {
    let Some(recovery_state) = recovery_state::load(recovery_cache_dir) else {
        return;
    };

    logging::info!("recovery state detected, attempting restore");
    {
        let mut state = lock_state(shared_state);
        state.persisted_recovery = None;
        state.internal_display_state = recovery_state.internal_display_state;
        state.external_display_state = recovery_state.external_display_state;
        state.keyboard_backlight_state = recovery_state.keyboard_backlight_state;
    }
    restore_display_state(shared_state, true, true, recovery_cache_dir);
}
