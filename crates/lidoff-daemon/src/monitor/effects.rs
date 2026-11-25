use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use lidoff_display::{
    Cursor, CursorError, ExternalDisplayDisableResult, ExternalDisplayError, ExternalDisplays,
    InternalDisplay, InternalDisplayError, InternalDisplayState, KeyboardBacklight,
    KeyboardBacklightError,
};
use lidoff_power::{Caffeinate, CaffeinateError};

use super::persistence::{persist_changed_recovery_state, persist_recovery_state};
use super::state::{MonitorAction, MonitorState, SharedMonitorState, lock_state};
use crate::logging;

static EFFECTS_LOCK: Mutex<()> = Mutex::new(());

fn lock_effects() -> MutexGuard<'static, ()> {
    match EFFECTS_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub(super) fn execute_monitor_action(
    shared_state: &SharedMonitorState,
    action: MonitorAction,
    recovery_cache_dir: &Path,
) {
    if action == MonitorAction::None && lock_state(shared_state).persisted_recovery.is_some() {
        return;
    }

    let _effects = lock_effects();
    if lock_state(shared_state).system_sleeping {
        return;
    }
    execute_monitor_action_locked(shared_state, action, recovery_cache_dir);
}

fn execute_monitor_action_locked(
    shared_state: &SharedMonitorState,
    action: MonitorAction,
    recovery_cache_dir: &Path,
) {
    match action {
        MonitorAction::None => {
            persist_changed_recovery_state(shared_state, recovery_cache_dir);
        }
        MonitorAction::RestoreDisplayState { log_restore, clear_internal_after_restore } => {
            restore_display_state_locked(
                shared_state,
                log_restore,
                clear_internal_after_restore,
            );
            persist_changed_recovery_state(shared_state, recovery_cache_dir);
        }
        MonitorAction::PrepareDisplayStateForSleep { log_restore } => {
            prepare_display_state_for_sleep_locked(shared_state, log_restore);
            persist_changed_recovery_state(shared_state, recovery_cache_dir);
        }
        MonitorAction::ResumePartialDim | MonitorAction::StartPartialDim => {
            start_partial_dim(shared_state, recovery_cache_dir);
        }
    }
}

pub(super) fn restore_display_state(
    shared_state: &SharedMonitorState,
    log_restore: bool,
    clear_internal_after_restore: bool,
    recovery_cache_dir: &Path,
) {
    let _effects = lock_effects();
    restore_display_state_locked(shared_state, log_restore, clear_internal_after_restore);
    persist_changed_recovery_state(shared_state, recovery_cache_dir);
}

fn restore_display_state_locked(
    shared_state: &SharedMonitorState,
    log_restore: bool,
    clear_internal_after_restore: bool,
) {
    let cursor_unlocked = unlock_cursor();
    restore_external_display_state(shared_state);
    restore_keyboard_backlight_state(shared_state, log_restore, cursor_unlocked);
    restore_internal_display_state(
        shared_state,
        log_restore,
        clear_internal_after_restore && cursor_unlocked,
    );
    stop_caffeinate(shared_state);
}

pub(super) fn prepare_display_state_for_sleep(
    shared_state: &SharedMonitorState,
    log_restore: bool,
    recovery_cache_dir: &Path,
) {
    let _effects = lock_effects();
    prepare_display_state_for_sleep_locked(shared_state, log_restore);
    persist_changed_recovery_state(shared_state, recovery_cache_dir);
}

fn prepare_display_state_for_sleep_locked(
    shared_state: &SharedMonitorState,
    log_restore: bool,
) {
    unlock_cursor();
    restore_external_display_state(shared_state);
    restore_keyboard_backlight_state(shared_state, log_restore, false);
    apply_internal_display_state(
        shared_state,
        false,
        log_restore,
        "preparing sleep brightness",
        "failed to prepare brightness before sleep",
    );
    stop_caffeinate(shared_state);
}

fn restore_keyboard_backlight_state(
    shared_state: &SharedMonitorState,
    log_restore: bool,
    clear_after_restore: bool,
) -> bool {
    let Some(saved_state) = lock_state(shared_state).keyboard_backlight_state else {
        return false;
    };

    if log_restore {
        logging::debug!("restoring keyboard backlight to {:.2}", saved_state.brightness);
    }

    let mut keyboard = KeyboardBacklight::new();
    if keyboard.restore_state(&saved_state).is_ok() {
        let mut state = lock_state(shared_state);
        if state.keyboard_backlight_state == Some(saved_state) && clear_after_restore {
            state.keyboard_backlight_state = None;
        }
        true
    } else {
        if log_restore {
            logging::error!("failed to restore keyboard backlight");
        }
        false
    }
}

fn start_caffeinate(shared_state: &SharedMonitorState) -> bool {
    if lock_state(shared_state).caffeinate_active {
        return false;
    }

    let mut caffeinate = Caffeinate::new();
    let active = match caffeinate.start() {
        Ok(()) | Err(CaffeinateError::AlreadyActive) => true,
        Err(error) => {
            logging::error!("failed to start caffeinate session: {error}");
            false
        }
    };

    if active {
        lock_state(shared_state).caffeinate_active = true;
    }

    active
}

fn stop_caffeinate(shared_state: &SharedMonitorState) -> bool {
    if !lock_state(shared_state).caffeinate_active {
        return false;
    }

    let mut caffeinate = Caffeinate::new();
    let inactive = match caffeinate.stop() {
        Ok(()) | Err(CaffeinateError::NotActive) => true,
        Err(error) => {
            logging::error!("failed to stop caffeinate session: {error}");
            false
        }
    };

    if inactive {
        lock_state(shared_state).caffeinate_active = false;
    }

    inactive
}

fn restore_external_display_state(shared_state: &SharedMonitorState) -> bool {
    let Some(mut saved_state) = lock_state(shared_state).external_display_state.take() else {
        return false;
    };

    let mut external = ExternalDisplays::new();
    match external.restore_state(&mut saved_state) {
        Ok(()) => {
            logging::debug!("restored external displays");
            true
        }
        Err(error) => {
            logging::error!("external display restore incomplete: {error}");
            lock_state(shared_state).external_display_state = Some(saved_state);
            false
        }
    }
}

fn restore_internal_display_state(
    shared_state: &SharedMonitorState,
    log_restore: bool,
    clear_after_restore: bool,
) {
    apply_internal_display_state(
        shared_state,
        clear_after_restore,
        log_restore,
        "restoring brightness",
        "failed to restore brightness",
    );
}

fn apply_internal_display_state(
    shared_state: &SharedMonitorState,
    clear_after_restore: bool,
    log_restore: bool,
    action: &str,
    error: &str,
) -> bool {
    let Some(saved_state) = lock_state(shared_state).internal_display_state else {
        return false;
    };

    if log_restore {
        logging::debug!("{action} to {:.2}", saved_state.brightness);
    }

    let mut internal = InternalDisplay::new();
    if internal.restore_state(&saved_state).is_ok() {
        let mut state = lock_state(shared_state);
        if state.internal_display_state == Some(saved_state) {
            state.last_nonzero_brightness = saved_state.brightness;
            if clear_after_restore {
                state.internal_display_state = None;
            }
        }
        true
    } else {
        if log_restore {
            logging::error!("{error}");
        }
        false
    }
}

fn capture_and_disable_external_display_state(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
) -> bool {
    let mut external = ExternalDisplays::new();
    let mut candidates = match external.get_state() {
        Ok(state) => state,
        Err(error) => {
            logging::error!("external display capture failed: {error}");
            return false;
        }
    };
    let previous = lock_state(shared_state).external_display_state.clone();
    let mut pending = previous.clone().unwrap_or_default();
    candidates.skylight_display_ids.retain(|id| !pending.skylight_display_ids.contains(id));
    if candidates.skylight_display_ids.is_empty() {
        return false;
    }

    pending.skylight_display_ids.extend_from_slice(&candidates.skylight_display_ids);
    lock_state(shared_state).external_display_state = Some(pending);
    if !persist_recovery_state(shared_state, recovery_cache_dir) {
        lock_state(shared_state).external_display_state = previous;
        return false;
    }

    let ExternalDisplayDisableResult { state: saved_state, disabled, failed } =
        external.disable_from_state(&candidates);
    let mut pending = previous.unwrap_or_default();
    pending.skylight_display_ids.extend_from_slice(&saved_state.skylight_display_ids);
    lock_state(shared_state).external_display_state =
        (!pending.skylight_display_ids.is_empty()).then_some(pending);
    persist_recovery_state(shared_state, recovery_cache_dir);

    if failed > 0 {
        logging::error!(
            "external display disable failed: {}",
            ExternalDisplayError::DisableFailed { disabled, failed }
        );
    }
    disabled > 0
}

fn start_partial_dim(shared_state: &SharedMonitorState, recovery_cache_dir: &Path) {
    let mut internal = InternalDisplay::new();
    let current_state = match internal.get_state() {
        Ok(state) => state,
        Err(error) => {
            logging::error!("failed to read brightness: {error}");
            return;
        }
    };

    let previous_internal_state = {
        let mut state = lock_state(shared_state);
        let previous = state.internal_display_state;
        if state.internal_display_state.is_none() {
            let brightness_to_restore =
                brightness_snapshot_for_dim(&mut state, current_state.brightness);
            state.internal_display_state =
                Some(InternalDisplayState { brightness: brightness_to_restore });
        }
        previous
    };

    if (previous_internal_state.is_none() || current_state.brightness > 0.0)
        && !persist_recovery_state(shared_state, recovery_cache_dir)
    {
        lock_state(shared_state).internal_display_state = previous_internal_state;
        return;
    }

    if matches!(
        internal.disable_from_state(current_state),
        Err(InternalDisplayError::BrightnessFailed)
    ) {
        lock_state(shared_state).internal_display_state = previous_internal_state;
        persist_recovery_state(shared_state, recovery_cache_dir);
        logging::error!("failed to dim display");
        return;
    }

    if current_state.brightness > 0.0 {
        logging::debug!("dimming display to 0.0");
    }

    capture_and_disable_keyboard_backlight_state(shared_state, recovery_cache_dir);
    capture_and_disable_external_display_state(shared_state, recovery_cache_dir);
    start_caffeinate(shared_state);
    lock_cursor(shared_state, recovery_cache_dir);
}

fn capture_and_disable_keyboard_backlight_state(
    shared_state: &SharedMonitorState,
    recovery_cache_dir: &Path,
) -> bool {
    let mut keyboard = KeyboardBacklight::new();
    let saved = lock_state(shared_state).keyboard_backlight_state;
    let current = match saved {
        Some(state) => keyboard.get_state_for(state.keyboard_id),
        None => keyboard.get_state(),
    };
    let current = match current {
        Ok(state) => state,
        Err(error) => {
            logging::error!("failed to read keyboard backlight: {error}");
            return false;
        }
    };
    if saved.is_some() && current.brightness == 0.0 {
        return false;
    }
    if saved.is_none() {
        lock_state(shared_state).keyboard_backlight_state = Some(current);
    }
    if !persist_recovery_state(shared_state, recovery_cache_dir) {
        lock_state(shared_state).keyboard_backlight_state = saved;
        return false;
    }
    handle_keyboard_backlight_disable_result(keyboard.disable_from_state(current))
}

fn handle_keyboard_backlight_disable_result(
    result: Result<(), KeyboardBacklightError>,
) -> bool {
    match result {
        Ok(()) => {
            logging::debug!("dimming keyboard backlight to 0.0");
            true
        }
        Err(KeyboardBacklightError::AlreadyDisabled) => false,
        Err(error) => {
            logging::error!("failed to dim keyboard backlight: {error}");
            false
        }
    }
}

fn lock_cursor(shared_state: &SharedMonitorState, recovery_cache_dir: &Path) -> bool {
    let mut cursor = Cursor::new();
    if cursor.is_locked() || !persist_recovery_state(shared_state, recovery_cache_dir) {
        return false;
    }
    match cursor.lock() {
        Ok(()) => {
            logging::debug!("locked cursor movement");
            true
        }
        Err(CursorError::AlreadyLocked) => false,
        Err(error) => {
            logging::error!("failed to lock cursor movement: {error}");
            false
        }
    }
}

fn unlock_cursor() -> bool {
    let mut cursor = Cursor::new();
    match cursor.unlock() {
        Ok(()) => {
            logging::debug!("unlocked cursor movement");
            true
        }
        Err(CursorError::AlreadyUnlocked) => true,
        Err(error) => {
            logging::error!("failed to unlock cursor movement: {error}");
            false
        }
    }
}

fn brightness_snapshot_for_dim(state: &mut MonitorState, current_brightness: f32) -> f32 {
    if current_brightness > 0.0 {
        state.last_nonzero_brightness = current_brightness;
        return current_brightness;
    }

    if state.last_nonzero_brightness > 0.0 {
        logging::debug!(
            "brightness is {:.2}; using last known value {:.2} for restore",
            current_brightness,
            state.last_nonzero_brightness
        );
        return state.last_nonzero_brightness;
    }

    current_brightness
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use super::super::state::MonitorState;
    use super::{
        MonitorAction, brightness_snapshot_for_dim,
        capture_and_disable_external_display_state,
        capture_and_disable_keyboard_backlight_state, execute_monitor_action,
    };

    thread_local! {
        static BRIGHTNESS: Cell<f32> = const { Cell::new(-1.0) };
        static BRIGHTNESS_CALLS: Cell<usize> = const { Cell::new(0) };
        static KEYBOARD_BRIGHTNESS: Cell<f32> = const { Cell::new(0.6) };
        static FAIL_KEYBOARD_WRITE: Cell<bool> = const { Cell::new(false) };
        static ALLOW_BRIGHTNESS_WRITE: Cell<bool> = const { Cell::new(false) };
        static CURSOR_LOCKED: Cell<bool> = const { Cell::new(false) };
        static FAIL_CURSOR_UNLOCK: Cell<bool> = const { Cell::new(false) };
        static EXTERNAL_DISPLAY_IDS: RefCell<Vec<u32>> = RefCell::new(vec![1, 2]);
        static EXTERNAL_DISABLE_IDS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static FAIL_EXTERNAL_DISABLE: Cell<u32> = const { Cell::new(0) };
        static EXTERNAL_RESTORE_IDS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static FAIL_EXTERNAL_RESTORE: Cell<bool> = const { Cell::new(true) };
        static SENSOR_INIT_SUCCEEDS: Cell<bool> = const { Cell::new(false) };
        static SENSOR_ANGLES: RefCell<std::collections::VecDeque<i32>> = const { RefCell::new(std::collections::VecDeque::new()) };
        static SENSOR_READS: Cell<usize> = const { Cell::new(0) };
        static CHECK_RECOVERY_CACHE: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
        static CAFFEINATE_ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    #[unsafe(export_name = "DisplaysListOnline")]
    extern "C" fn displays_list_online(
        display_ids: *mut u32,
        capacity: usize,
        count_out: *mut usize,
    ) -> u8 {
        EXTERNAL_DISPLAY_IDS.with_borrow(|ids| {
            assert!(capacity >= ids.len());
            unsafe {
                std::ptr::copy_nonoverlapping(ids.as_ptr(), display_ids, ids.len());
                *count_out = ids.len();
            }
        });
        1
    }

    #[unsafe(export_name = "DisplayIsBuiltin")]
    extern "C" fn display_is_builtin(display_id: u32) -> u8 {
        u8::from(display_id == 1)
    }

    #[unsafe(export_name = "BrightnessGet")]
    extern "C" fn brightness_get() -> f32 {
        BRIGHTNESS_CALLS.set(BRIGHTNESS_CALLS.get() + 1);
        BRIGHTNESS.get()
    }

    #[unsafe(export_name = "BrightnessSet")]
    extern "C" fn brightness_set(brightness: f32) -> u8 {
        BRIGHTNESS_CALLS.set(BRIGHTNESS_CALLS.get() + 1);
        if !ALLOW_BRIGHTNESS_WRITE.get() {
            return 0;
        }
        if let Some(saved) = cached_state_before_effect() {
            assert!(saved.internal_display_state.is_some());
        }
        BRIGHTNESS.set(brightness);
        1
    }

    #[unsafe(export_name = "KeyboardBacklightGet")]
    extern "C" fn keyboard_backlight_get(keyboard_id: *mut u64, select_first: bool) -> f32 {
        if select_first {
            unsafe {
                *keyboard_id = 7;
            }
        } else {
            assert_eq!(unsafe { *keyboard_id }, 7);
        }
        KEYBOARD_BRIGHTNESS.get()
    }

    #[unsafe(export_name = "KeyboardBacklightSet")]
    extern "C" fn keyboard_backlight_set(keyboard_id: u64, brightness: f32) -> u8 {
        assert_eq!(keyboard_id, 7);
        if FAIL_KEYBOARD_WRITE.get() {
            return 0;
        }
        if let Some(saved) = cached_state_before_effect() {
            assert!(saved.keyboard_backlight_state.is_some());
        }
        KEYBOARD_BRIGHTNESS.set(brightness);
        1
    }

    #[unsafe(export_name = "CursorIsLocked")]
    extern "C" fn cursor_is_locked() -> u8 {
        u8::from(CURSOR_LOCKED.get())
    }

    #[unsafe(export_name = "CursorLock")]
    extern "C" fn cursor_lock() -> u8 {
        if let Some(saved) = cached_state_before_effect() {
            assert!(saved.internal_display_state.is_some());
        }
        CURSOR_LOCKED.set(true);
        1
    }

    #[unsafe(export_name = "CursorUnlock")]
    extern "C" fn cursor_unlock() -> u8 {
        if FAIL_CURSOR_UNLOCK.get() {
            return 0;
        }
        CURSOR_LOCKED.set(false);
        1
    }

    #[unsafe(export_name = "SkylightFinalize")]
    extern "C" fn skylight_finalize() -> u8 {
        1
    }

    #[unsafe(export_name = "SkylightDisableDisplay")]
    extern "C" fn skylight_disable_display(display_id: u32) -> u8 {
        if let Some(saved) = cached_state_before_effect() {
            assert!(
                saved
                    .external_display_state
                    .unwrap()
                    .skylight_display_ids
                    .contains(&display_id)
            );
        }
        EXTERNAL_DISABLE_IDS.with_borrow_mut(|ids| ids.push(display_id));
        u8::from(display_id != FAIL_EXTERNAL_DISABLE.get())
    }

    #[unsafe(export_name = "SkylightRestoreFromState")]
    extern "C" fn skylight_restore_from_state(display_ids: *const u32, count: usize) -> usize {
        let display_ids = unsafe { std::slice::from_raw_parts(display_ids, count) };
        EXTERNAL_RESTORE_IDS.with_borrow_mut(|ids| ids.extend_from_slice(display_ids));
        let fail = FAIL_EXTERNAL_RESTORE.get();
        display_ids.iter().filter(|&&id| !fail || id != 6).count()
    }

    #[test]
    fn keyboard_write_failure_does_not_deadlock() {
        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        let worker_state = shared_state.clone();
        let cache_dir =
            std::env::temp_dir().join(format!("lidoff-keyboard-write-{}", std::process::id()));
        let worker_cache = cache_dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            FAIL_KEYBOARD_WRITE.set(true);
            tx.send(capture_and_disable_keyboard_backlight_state(
                &worker_state,
                &worker_cache,
            ))
            .unwrap();
        });

        assert!(
            !rx.recv_timeout(std::time::Duration::from_secs(5))
                .expect("keyboard disable deadlocked")
        );
        worker.join().unwrap();
        assert_eq!(
            shared_state.lock().unwrap().keyboard_backlight_state,
            Some(lidoff_display::KeyboardBacklightState { keyboard_id: 7, brightness: 0.6 })
        );
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn keyboard_write_retry_preserves_original_brightness() {
        use lidoff_display::KeyboardBacklightState;

        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        let saved = Some(KeyboardBacklightState { keyboard_id: 7, brightness: 0.6 });
        let cache_dir = std::env::temp_dir()
            .join(format!("lidoff-keyboard-write-retry-{}", std::process::id()));
        shared_state.lock().unwrap().keyboard_backlight_state = saved;
        KEYBOARD_BRIGHTNESS.set(0.25);
        FAIL_KEYBOARD_WRITE.set(true);
        assert!(!capture_and_disable_keyboard_backlight_state(&shared_state, &cache_dir));
        assert_eq!(shared_state.lock().unwrap().keyboard_backlight_state, saved);

        KEYBOARD_BRIGHTNESS.set(0.0);
        FAIL_KEYBOARD_WRITE.set(false);
        capture_and_disable_keyboard_backlight_state(&shared_state, &cache_dir);
        assert!(super::restore_keyboard_backlight_state(&shared_state, false, true));
        assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.6);
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    fn failed_cursor_unlock_retains_recovery_until_retry_succeeds() {
        use super::super::transitions::handle_open_locked;
        use lidoff_display::InternalDisplayState;

        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        shared_state.lock().unwrap().internal_display_state =
            Some(InternalDisplayState { brightness: 0.5 });
        ALLOW_BRIGHTNESS_WRITE.set(true);
        CURSOR_LOCKED.set(true);
        FAIL_CURSOR_UNLOCK.set(true);
        let cache_dir =
            std::env::temp_dir().join(format!("lidoff-cursor-retry-{}", std::process::id()));

        for failed in [true, false] {
            FAIL_CURSOR_UNLOCK.set(failed);
            let action = handle_open_locked(
                &mut shared_state.lock().unwrap(),
                std::time::Instant::now(),
                false,
            );
            assert!(matches!(action, MonitorAction::RestoreDisplayState { .. }));
            execute_monitor_action(&shared_state, action, &cache_dir);
            assert_eq!(CURSOR_LOCKED.get(), failed);
            assert_eq!(cache_dir.join("state.bin").exists(), failed);
        }

        assert!(shared_state.lock().unwrap().internal_display_state.is_none());
        assert_eq!(
            handle_open_locked(
                &mut shared_state.lock().unwrap(),
                std::time::Instant::now(),
                false,
            ),
            MonitorAction::None
        );
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    fn external_disable_retries_failures_and_picks_up_new_displays() {
        use lidoff_display::{InternalDisplayState, KeyboardBacklightState};

        for displays in [vec![1, 2], vec![1, 2, 3]] {
            EXTERNAL_DISPLAY_IDS.set(displays);
            EXTERNAL_DISABLE_IDS.take();
            FAIL_EXTERNAL_DISABLE.set(2);
            BRIGHTNESS.set(0.0);
            KEYBOARD_BRIGHTNESS.set(0.0);
            let shared_state = Arc::new(Mutex::new(MonitorState::new()));
            {
                let mut state = shared_state.lock().unwrap();
                state.internal_display_state = Some(InternalDisplayState { brightness: 0.5 });
                state.keyboard_backlight_state =
                    Some(KeyboardBacklightState { keyboard_id: 7, brightness: 0.6 });
                state.caffeinate_active = true;
            }
            let cache_dir = std::env::temp_dir()
                .join(format!("lidoff-external-retry-{}", std::process::id()));
            CHECK_RECOVERY_CACHE.set(Some(cache_dir.clone()));
            execute_monitor_action(&shared_state, MonitorAction::ResumePartialDim, &cache_dir);

            FAIL_EXTERNAL_DISABLE.set(0);
            execute_monitor_action(&shared_state, MonitorAction::ResumePartialDim, &cache_dir);
            EXTERNAL_DISPLAY_IDS.with_borrow_mut(|ids| ids.push(4));
            execute_monitor_action(&shared_state, MonitorAction::ResumePartialDim, &cache_dir);

            EXTERNAL_DISABLE_IDS.with_borrow(|ids| {
                assert_eq!(ids.iter().filter(|&&id| id == 2).count(), 2);
                assert_eq!(ids.iter().filter(|&&id| id == 3).count(), ids.contains(&3).into());
                assert_eq!(ids.iter().filter(|&&id| id == 4).count(), 1);
            });
            let saved = crate::recovery_state::load(&cache_dir).unwrap();
            let expected: Vec<_> = EXTERNAL_DISPLAY_IDS.with_borrow(|ids| ids[1..].to_vec());
            let mut actual =
                saved.external_display_state.unwrap().skylight_display_ids.to_vec();
            actual.sort_unstable();
            assert_eq!(actual, expected);
            std::fs::remove_dir_all(cache_dir).unwrap();
        }
    }

    #[test]
    fn failed_dimming_preserves_pending_recovery_state() {
        use crate::recovery_state::{self, RecoveryStateData};
        use lidoff_display::{
            ExternalDisplayState, InternalDisplayState, KeyboardBacklightState,
        };

        BRIGHTNESS.set(0.25);
        for action in [MonitorAction::StartPartialDim, MonitorAction::ResumePartialDim] {
            let mut pending = RecoveryStateData {
                external_display_state: Some(ExternalDisplayState {
                    skylight_display_ids: vec![2].into(),
                }),
                ..RecoveryStateData::default()
            };
            if action == MonitorAction::ResumePartialDim {
                pending.internal_display_state =
                    Some(InternalDisplayState { brightness: 0.5 });
                pending.keyboard_backlight_state =
                    Some(KeyboardBacklightState { keyboard_id: 7, brightness: 0.6 });
            }
            let shared_state = Arc::new(Mutex::new(MonitorState::new()));
            {
                let mut state = shared_state.lock().unwrap();
                state.internal_display_state = pending.internal_display_state;
                state.external_display_state = pending.external_display_state.clone();
                state.keyboard_backlight_state = pending.keyboard_backlight_state;
            }
            let cache_dir = std::env::temp_dir()
                .join(format!("lidoff-dim-failure-{action:?}-{}", std::process::id()));
            super::persist_recovery_state(&shared_state, &cache_dir);

            execute_monitor_action(&shared_state, action, &cache_dir);

            {
                let state = shared_state.lock().unwrap();
                assert_eq!(state.internal_display_state, pending.internal_display_state);
                assert_eq!(state.external_display_state, pending.external_display_state);
                assert_eq!(state.keyboard_backlight_state, pending.keyboard_backlight_state);
            }
            assert_eq!(recovery_state::load(&cache_dir), Some(pending));
            std::fs::remove_dir_all(cache_dir).unwrap();
        }
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn keyboard_read_retry_saves_brightness_for_restore() {
        use lidoff_display::{
            ExternalDisplayState, InternalDisplayState, KeyboardBacklightState,
        };

        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        {
            let mut state = shared_state.lock().unwrap();
            state.internal_display_state = Some(InternalDisplayState { brightness: 0.5 });
            state.external_display_state = Some(ExternalDisplayState::default());
            state.caffeinate_active = true;
        }
        BRIGHTNESS.set(0.0);
        KEYBOARD_BRIGHTNESS.set(-1.0);
        let cache_dir = std::env::temp_dir()
            .join(format!("lidoff-keyboard-retry-test-{}", std::process::id()));
        assert!(!capture_and_disable_keyboard_backlight_state(&shared_state, &cache_dir));

        KEYBOARD_BRIGHTNESS.set(0.6);
        CHECK_RECOVERY_CACHE.set(Some(cache_dir.clone()));
        execute_monitor_action(&shared_state, MonitorAction::ResumePartialDim, &cache_dir);

        let saved_state = Some(KeyboardBacklightState { keyboard_id: 7, brightness: 0.6 });
        assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.0);
        assert_eq!(shared_state.lock().unwrap().keyboard_backlight_state, saved_state);
        assert_eq!(
            crate::recovery_state::load(&cache_dir).unwrap().keyboard_backlight_state,
            saved_state
        );
        assert!(super::restore_keyboard_backlight_state(&shared_state, false, true));
        assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.6);
        assert!(shared_state.lock().unwrap().keyboard_backlight_state.is_none());
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    fn fully_closed_restores_external_displays_and_retries_failures() {
        use super::super::transitions::handle_fully_closed_locked;
        use lidoff_display::ExternalDisplayState;

        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        shared_state.lock().unwrap().external_display_state =
            Some(ExternalDisplayState { skylight_display_ids: vec![3, 6].into() });
        let cache_dir = std::env::temp_dir()
            .join(format!("lidoff-external-sleep-test-{}", std::process::id()));
        assert!(capture_and_disable_external_display_state(&shared_state, &cache_dir));
        let saved_state = ExternalDisplayState { skylight_display_ids: vec![3, 6, 2].into() };
        assert_eq!(shared_state.lock().unwrap().external_display_state, Some(saved_state));
        execute_monitor_action(
            &shared_state,
            MonitorAction::PrepareDisplayStateForSleep { log_restore: false },
            &cache_dir,
        );
        assert_eq!(EXTERNAL_RESTORE_IDS.with_borrow(Clone::clone), [3, 6, 2]);
        let pending_state = ExternalDisplayState { skylight_display_ids: vec![6].into() };
        assert_eq!(
            shared_state.lock().unwrap().external_display_state,
            Some(pending_state.clone())
        );
        assert_eq!(
            crate::recovery_state::load(&cache_dir).unwrap().external_display_state,
            Some(pending_state.clone())
        );

        // An atomic replacement would leave this hard link pointing to the old inode.
        use std::os::unix::fs::MetadataExt;
        let cache_file = cache_dir.join("state.bin");
        let previous = cache_dir.join("previous.bin");
        std::fs::hard_link(&cache_file, &previous).unwrap();
        let action = handle_fully_closed_locked(
            &mut shared_state.lock().unwrap(),
            std::time::Instant::now(),
            false,
        );
        execute_monitor_action(&shared_state, action, &cache_dir);
        assert_eq!(EXTERNAL_RESTORE_IDS.with_borrow(Clone::clone), [3, 6, 2, 6]);
        assert_eq!(shared_state.lock().unwrap().external_display_state, Some(pending_state));

        assert_eq!(
            std::fs::metadata(&previous).unwrap().ino(),
            std::fs::metadata(&cache_file).unwrap().ino()
        );

        FAIL_EXTERNAL_RESTORE.set(false);
        let action = handle_fully_closed_locked(
            &mut shared_state.lock().unwrap(),
            std::time::Instant::now(),
            false,
        );
        assert!(matches!(action, MonitorAction::PrepareDisplayStateForSleep { .. }));
        execute_monitor_action(&shared_state, action, &cache_dir);

        assert_eq!(EXTERNAL_RESTORE_IDS.with_borrow(Clone::clone), [3, 6, 2, 6, 6]);
        assert!(shared_state.lock().unwrap().external_display_state.is_none());
        assert!(!cache_dir.join("state.bin").exists());
        assert_eq!(
            handle_fully_closed_locked(
                &mut shared_state.lock().unwrap(),
                std::time::Instant::now(),
                false,
            ),
            MonitorAction::None
        );
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    fn queued_actions_preserve_sleep_recovery_state() {
        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        shared_state.lock().unwrap().system_sleeping = true;
        let cache_dir =
            std::env::temp_dir().join(format!("lidoff-sleep-test-{}", std::process::id()));

        let saved = Some(lidoff_display::InternalDisplayState { brightness: 0.5 });
        shared_state.lock().unwrap().internal_display_state = saved;
        assert!(super::persist_recovery_state(&shared_state, &cache_dir));
        ALLOW_BRIGHTNESS_WRITE.set(true);
        for action in [
            MonitorAction::StartPartialDim,
            MonitorAction::ResumePartialDim,
            MonitorAction::PrepareDisplayStateForSleep { log_restore: false },
            MonitorAction::RestoreDisplayState {
                log_restore: false,
                clear_internal_after_restore: true,
            },
        ] {
            execute_monitor_action(&shared_state, action, &cache_dir);
        }

        assert_eq!(BRIGHTNESS_CALLS.get(), 0);
        assert!(!shared_state.lock().unwrap().caffeinate_active);
        assert_eq!(
            crate::recovery_state::load(&cache_dir).unwrap().internal_display_state,
            saved
        );
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn dimming_uses_current_nonzero_brightness_for_restore() {
        let mut state = MonitorState::new();
        assert_eq!(brightness_snapshot_for_dim(&mut state, 0.42), 0.42);
        assert_eq!(state.last_nonzero_brightness, 0.42);
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn dimming_reuses_last_nonzero_brightness_when_current_is_zero() {
        let mut state = MonitorState::new();
        state.last_nonzero_brightness = 0.64;

        assert_eq!(brightness_snapshot_for_dim(&mut state, 0.0), 0.64);
        assert_eq!(state.last_nonzero_brightness, 0.64);
    }

    #[unsafe(export_name = "LidSensorInit")]
    extern "C" fn lid_sensor_init() -> u8 {
        u8::from(SENSOR_INIT_SUCCEEDS.get())
    }

    #[unsafe(export_name = "LidSensorGetAngle")]
    extern "C" fn lid_sensor_angle() -> i32 {
        SENSOR_READS.set(SENSOR_READS.get() + 1);
        SENSOR_ANGLES.with_borrow_mut(|angles| angles.pop_front().unwrap_or(-1))
    }

    #[unsafe(export_name = "LidSensorClose")]
    extern "C" fn lid_sensor_close() {}

    #[unsafe(export_name = "CaffeinateStart")]
    extern "C" fn caffeinate_start() -> u8 {
        CAFFEINATE_ACTIVE.set(true);
        0
    }

    #[unsafe(export_name = "CaffeinateStop")]
    extern "C" fn caffeinate_stop() -> u8 {
        CAFFEINATE_ACTIVE.set(false);
        0
    }

    #[unsafe(export_name = "PowerObserverRunLoop")]
    extern "C" fn power_observer_run_loop(
        _will_sleep: extern "C" fn(*mut std::ffi::c_void),
        _did_wake: extern "C" fn(*mut std::ffi::c_void),
        _context: *mut std::ffi::c_void,
        startup: extern "C" fn(u8, *mut std::ffi::c_void),
        startup_context: *mut std::ffi::c_void,
    ) -> u8 {
        startup(0, startup_context);
        0
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn sensor_initialization_failure_still_recovers() {
        use crate::recovery_state::{self, RecoveryStateData};
        use lidoff_display::InternalDisplayState;

        let cache_dir =
            std::env::temp_dir().join(format!("lidoff-sensor-init-{}", std::process::id()));
        recovery_state::save(
            &cache_dir,
            &RecoveryStateData {
                internal_display_state: Some(InternalDisplayState { brightness: 0.5 }),
                ..RecoveryStateData::default()
            },
        )
        .unwrap();
        ALLOW_BRIGHTNESS_WRITE.set(true);
        BRIGHTNESS.set(0.0);
        CURSOR_LOCKED.set(true);
        let config = crate::DaemonConfig {
            threshold: 30,
            interval_ms: 0,
            verbose: false,
            recovery_cache_dir: cache_dir.clone(),
        };
        assert!(!crate::run(&config));
        assert_eq!(BRIGHTNESS.get(), 0.5);
        assert!(!CURSOR_LOCKED.get());
        assert!(!cache_dir.join("state.bin").exists());
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn repeated_sensor_read_failures_restore_before_exit() {
        let cache_dir =
            std::env::temp_dir().join(format!("lidoff-sensor-read-{}", std::process::id()));
        SENSOR_INIT_SUCCEEDS.set(true);
        SENSOR_ANGLES.set([20, 20, -1, -1, -1].into());
        ALLOW_BRIGHTNESS_WRITE.set(true);
        BRIGHTNESS.set(0.5);
        KEYBOARD_BRIGHTNESS.set(0.6);
        let config = crate::DaemonConfig {
            threshold: 30,
            interval_ms: 0,
            verbose: false,
            recovery_cache_dir: cache_dir.clone(),
        };
        assert!(!crate::monitor::run(&config, &AtomicBool::new(true)));
        assert_eq!(SENSOR_READS.get(), 5);
        assert_eq!(BRIGHTNESS.get(), 0.5);
        assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.6);
        assert!(!CURSOR_LOCKED.get());
        assert_eq!(EXTERNAL_RESTORE_IDS.with_borrow(Clone::clone), [2]);
        assert!(!cache_dir.join("state.bin").exists());
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    fn cached_state_before_effect() -> Option<crate::recovery_state::RecoveryStateData> {
        CHECK_RECOVERY_CACHE.with_borrow(|cache| {
            cache.as_ref().map(|path| {
                crate::recovery_state::load(path)
                    .expect("recovery state must precede hardware changes")
            })
        })
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn dimming_saves_each_snapshot_before_changing_hardware() {
        let shared_state = Arc::new(Mutex::new(MonitorState::new()));
        let cache_dir = std::env::temp_dir()
            .join(format!("lidoff-save-before-dim-{}", std::process::id()));
        CHECK_RECOVERY_CACHE.set(Some(cache_dir.clone()));
        ALLOW_BRIGHTNESS_WRITE.set(true);
        BRIGHTNESS.set(0.5);
        KEYBOARD_BRIGHTNESS.set(0.6);
        execute_monitor_action(&shared_state, MonitorAction::StartPartialDim, &cache_dir);
        assert_eq!(BRIGHTNESS.get(), 0.0);
        assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.0);
        assert!(CURSOR_LOCKED.get());
        assert!(CAFFEINATE_ACTIVE.get());
        let saved = crate::recovery_state::load(&cache_dir).unwrap();
        assert_eq!(saved.internal_display_state.unwrap().brightness, 0.5);
        assert_eq!(saved.keyboard_backlight_state.unwrap().brightness, 0.6);
        assert_eq!(saved.external_display_state.unwrap().skylight_display_ids.as_slice(), [2]);
        std::fs::remove_dir_all(cache_dir).unwrap();
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn failed_recovery_save_prevents_dimming() {
        use lidoff_display::InternalDisplayState;
        let cache_dir = std::env::temp_dir()
            .join(format!("lidoff-save-before-dim-failure-{}", std::process::id()));
        std::fs::write(&cache_dir, b"not a directory").unwrap();
        for action in [MonitorAction::StartPartialDim, MonitorAction::ResumePartialDim] {
            let shared_state = Arc::new(Mutex::new(MonitorState::new()));
            let previous = (action == MonitorAction::ResumePartialDim)
                .then_some(InternalDisplayState { brightness: 0.7 });
            shared_state.lock().unwrap().internal_display_state = previous;
            ALLOW_BRIGHTNESS_WRITE.set(true);
            BRIGHTNESS.set(0.5);
            KEYBOARD_BRIGHTNESS.set(0.6);
            execute_monitor_action(&shared_state, action, &cache_dir);
            assert_eq!(BRIGHTNESS.get(), 0.5);
            assert_eq!(KEYBOARD_BRIGHTNESS.get(), 0.6);
            assert!(!CURSOR_LOCKED.get());
            assert!(!CAFFEINATE_ACTIVE.get());
            assert!(EXTERNAL_DISABLE_IDS.with_borrow(Vec::is_empty));
            assert_eq!(shared_state.lock().unwrap().internal_display_state, previous);
        }
        std::fs::remove_file(cache_dir).unwrap();
    }
}
