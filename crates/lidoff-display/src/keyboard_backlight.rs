use std::marker::PhantomData;
use std::rc::Rc;

use rkyv::{Archive, Deserialize, Serialize};
use thiserror::Error;

use crate::shim::{keyboard_backlight_get, keyboard_backlight_set};

#[derive(Debug, Default)]
pub struct KeyboardBacklight {
    _not_thread_safe: PhantomData<Rc<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Archive, Serialize, Deserialize)]
pub struct KeyboardBacklightState {
    pub keyboard_id: u64,
    pub brightness: f32,
}

#[derive(Error, Debug)]
pub enum KeyboardBacklightError {
    #[error("already disabled")]
    AlreadyDisabled,

    #[error("failed to set keyboard backlight")]
    BrightnessFailed,

    #[error("failed to get keyboard backlight")]
    GetBrightnessFailed,
}

impl KeyboardBacklight {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_disabled(&mut self) -> bool {
        self.get_state().is_ok_and(|state| state.brightness == 0.0)
    }

    pub fn disable(&mut self) -> Result<(), KeyboardBacklightError> {
        let state = self.get_state()?;
        self.disable_from_state(state)
    }

    pub fn get_state(&mut self) -> Result<KeyboardBacklightState, KeyboardBacklightError> {
        Self::read_state(None)
    }

    pub fn get_state_for(
        &mut self,
        keyboard_id: u64,
    ) -> Result<KeyboardBacklightState, KeyboardBacklightError> {
        Self::read_state(Some(keyboard_id))
    }

    fn read_state(
        target: Option<u64>,
    ) -> Result<KeyboardBacklightState, KeyboardBacklightError> {
        let mut keyboard_id = target.unwrap_or_default();
        let brightness = keyboard_backlight_get(&mut keyboard_id, target.is_none());
        if brightness < 0.0 {
            return Err(KeyboardBacklightError::GetBrightnessFailed);
        }

        Ok(KeyboardBacklightState { keyboard_id, brightness })
    }

    pub fn restore_state(
        &mut self,
        state: &KeyboardBacklightState,
    ) -> Result<(), KeyboardBacklightError> {
        if !keyboard_backlight_set(state.keyboard_id, state.brightness.clamp(0.0, 1.0)) {
            return Err(KeyboardBacklightError::BrightnessFailed);
        }

        Ok(())
    }

    pub fn disable_from_state(
        &mut self,
        state: KeyboardBacklightState,
    ) -> Result<(), KeyboardBacklightError> {
        if state.brightness == 0.0 {
            return Err(KeyboardBacklightError::AlreadyDisabled);
        }

        if !keyboard_backlight_set(state.keyboard_id, 0.0) {
            return Err(KeyboardBacklightError::BrightnessFailed);
        }

        Ok(())
    }
}
