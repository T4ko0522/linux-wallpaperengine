//! Playback-gain FFI linkage and argument errors require no display or device.
use legacy_scene::{Error, ErrorKind, raw};
#[test]
fn audio_gain_rejects_null_session_and_returns_owned_error() {
    let status = unsafe { raw::lwe_scene_set_audio_gain(std::ptr::null_mut(), 1, 0.5, 0) };
    let error = Error::from_status(status).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Native(raw::INVALID_ARGUMENT));
    assert_eq!(error.message, b"null session");
}
