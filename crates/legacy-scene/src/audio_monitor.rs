use crate::Error;
use crate::raw::{self, RawAudioMonitor};
use std::ptr::{self, NonNull};

pub use crate::raw::{AudioBands, AudioSpectrum};

impl Default for AudioSpectrum {
    fn default() -> Self {
        Self {
            audio16: [0.; 16],
            audio32: [0.; 32],
            audio64: [0.; 64],
        }
    }
}

/// Default output monitor, owned and polled on one thread. The stream and
/// its callbacks are released together when the owner is dropped.
pub struct AudioMonitor(NonNull<RawAudioMonitor>);

impl AudioMonitor {
    pub fn new() -> Result<Self, Error> {
        let mut handle = ptr::null_mut();
        // Native publishes a uniquely owned handle only on success.
        Error::from_status(unsafe { raw::lwe_scene_audio_monitor_create(&mut handle) })?;
        Ok(Self(NonNull::new(handle).expect("audio monitor handle")))
    }

    pub fn poll(&mut self) -> Result<AudioBands, Error> {
        let mut bands = AudioBands::default();
        // The live handle and output remain exclusively borrowed for this call.
        Error::from_status(unsafe {
            raw::lwe_scene_audio_monitor_poll_stereo(self.0.as_ptr(), &mut bands)
        })?;
        Ok(bands)
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        unsafe { raw::lwe_scene_audio_monitor_destroy(self.0.as_ptr()) };
    }
}
