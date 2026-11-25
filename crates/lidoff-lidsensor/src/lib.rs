use std::{
    ffi::{c_int, c_uchar},
    marker::PhantomData,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};
use thiserror::Error;

/// Represents errors that can occur when interacting with the lid sensor.
#[derive(Error, Debug)]
pub enum SensorError {
    #[error("lid sensor is already open")]
    AlreadyOpen,

    #[error("lid sensor initialization failed")]
    InitFailed,

    #[error("lid sensor angle reading failed")]
    ReadFailed,

    #[error("lid sensor angle out of range")]
    AngleOutOfRange,
}

unsafe extern "C" {
    fn LidSensorInit() -> c_uchar;
    fn LidSensorClose();
    fn LidSensorGetAngle() -> c_int;
}

static SENSOR_IN_USE: AtomicBool = AtomicBool::new(false);

const LID_ANGLE_ERROR: i32 = -1;

#[derive(Debug)]
pub struct LidSensor {
    _not_thread_safe: PhantomData<Rc<()>>,
}

impl LidSensor {
    /// Initializes the lid sensor.
    ///
    /// Returns an error if the sensor could not be initialized.
    pub fn new() -> Result<Self, SensorError> {
        SENSOR_IN_USE
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| SensorError::AlreadyOpen)?;
        if unsafe { LidSensorInit() == 0 } {
            SENSOR_IN_USE.store(false, Ordering::Release);
            Err(SensorError::InitFailed)
        } else {
            Ok(Self { _not_thread_safe: PhantomData })
        }
    }

    /// Returns the current lid angle as an integer.
    ///
    /// Returns an error if the angle could not be read.
    pub fn get_angle(&mut self) -> Result<u32, SensorError> {
        unsafe {
            let angle = LidSensorGetAngle();
            if angle == LID_ANGLE_ERROR {
                Err(SensorError::ReadFailed)
            } else {
                let uangle = angle.try_into().map_err(|_| SensorError::AngleOutOfRange)?;
                Ok(uangle)
            }
        }
    }
}

impl Drop for LidSensor {
    fn drop(&mut self) {
        unsafe {
            LidSensorClose();
        }
        SENSOR_IN_USE.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static OPEN: AtomicBool = AtomicBool::new(false);
    static AVAILABLE: AtomicBool = AtomicBool::new(false);

    #[unsafe(export_name = "LidSensorInit")]
    extern "C" fn init() -> u8 {
        let available = AVAILABLE.load(Ordering::Relaxed);
        OPEN.store(available, Ordering::Relaxed);
        u8::from(available)
    }

    #[unsafe(export_name = "LidSensorGetAngle")]
    extern "C" fn angle() -> i32 {
        if OPEN.load(Ordering::Relaxed) { 90 } else { -1 }
    }

    #[unsafe(export_name = "LidSensorClose")]
    extern "C" fn close() {
        OPEN.store(false, Ordering::Relaxed);
    }

    #[test]
    fn only_one_sensor_owns_the_device_until_drop() {
        assert!(matches!(LidSensor::new(), Err(SensorError::InitFailed)));
        AVAILABLE.store(true, Ordering::Relaxed);
        let mut sensor = LidSensor::new().unwrap();
        std::thread::spawn(|| {
            assert!(matches!(LidSensor::new(), Err(SensorError::AlreadyOpen)))
        })
        .join()
        .unwrap();
        assert_eq!(sensor.get_angle().unwrap(), 90);
        drop(sensor);
        assert!(!OPEN.load(Ordering::Relaxed));
        assert!(LidSensor::new().is_ok());
    }
}
