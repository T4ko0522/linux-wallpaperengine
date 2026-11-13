//! Real shared-library boundary checks. No display or GL context is created.
use legacy_scene::{Error, ErrorKind, raw};
use std::ptr;

#[test]
fn failed_create_clears_handle_and_errors_are_owned_copies() {
    unsafe {
        let mut scene = ptr::dangling_mut();
        let status = raw::lwe_scene_create(ptr::null(), &mut scene);
        assert_eq!(status, raw::INVALID_ARGUMENT);
        assert!(scene.is_null());
        let error = Error::from_status(status).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Native(raw::INVALID_ARGUMENT));
        assert_eq!(error.message, b"null create argument");
        assert_eq!(raw::lwe_scene_destroy(&mut scene), raw::OK);
        assert_eq!(raw::lwe_scene_error(ptr::null_mut(), 0), 1);
        assert_eq!(error.message, b"null create argument");
    }
}

#[test]
fn invalid_layout_and_version_are_rejected_before_gl() {
    unsafe {
        let mut options: raw::Options = std::mem::zeroed();
        let mut scene = ptr::null_mut();
        assert_eq!(
            raw::lwe_scene_create(&options, &mut scene),
            raw::INVALID_ARGUMENT
        );
        options.struct_size = std::mem::size_of::<raw::Options>() as u32;
        options.abi_version = raw::ABI_VERSION + 1;
        assert_eq!(
            raw::lwe_scene_create(&options, &mut scene),
            raw::UNSUPPORTED_VERSION
        );
        assert!(scene.is_null());
        let mut small = [0x7f as std::ffi::c_char; 4];
        let required = raw::lwe_scene_error(small.as_mut_ptr(), small.len());
        assert!(required > small.len());
        assert_eq!(small[3], 0);
        assert_eq!(
            Error::from_status(raw::UNSUPPORTED_VERSION)
                .unwrap_err()
                .message,
            b"unsupported ABI version"
        );
    }
}

#[test]
fn partial_asset_creation_failure_does_not_retain_inputs_or_output() {
    unsafe extern "C" fn resolver(
        userdata: *mut std::ffi::c_void,
        _: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_void {
        unsafe {
            *userdata.cast::<u32>() += 1;
        }
        ptr::null_mut()
    }
    unsafe {
        let mut options: raw::Options = std::mem::zeroed();
        options.struct_size = std::mem::size_of::<raw::Options>() as u32;
        options.abi_version = raw::ABI_VERSION;
        options.width = 1;
        options.height = 1;
        options.get_proc_address = Some(resolver);
        let mut resolver_calls = 0_u32;
        options.gl_userdata = (&mut resolver_calls as *mut u32).cast();
        // These test-local buffers are freed immediately after create returns.
        let result = {
            let path = format!("/lwe-nonexistent-project-{}", std::process::id());
            options.project_directory = raw::StringSlice {
                data: path.as_ptr().cast(),
                size: path.len(),
            };
            options.assets_directory = options.project_directory;
            let mut scene = ptr::dangling_mut();
            let status = raw::lwe_scene_create(&options, &mut scene);
            assert_eq!(status, raw::FAILED);
            assert!(scene.is_null());
            Error::from_status(status).unwrap_err()
        };
        assert!(!result.message.is_empty());
        assert_eq!(resolver_calls, 0);
        let saved = result.message.clone();
        let mut scene = ptr::null_mut();
        assert_eq!(raw::lwe_scene_destroy(&mut scene), raw::OK);
        assert_eq!(result.message, saved);
    }
}

#[test]
fn null_session_operations_are_rejected_and_errors_are_thread_local() {
    unsafe {
        assert_eq!(
            raw::lwe_scene_update_frame(ptr::null_mut(), ptr::null()),
            raw::INVALID_ARGUMENT
        );
        assert_eq!(
            raw::lwe_scene_render(ptr::null_mut(), ptr::null()),
            raw::INVALID_ARGUMENT
        );
        assert_eq!(
            raw::lwe_scene_resize(ptr::null_mut(), 1, 1),
            raw::INVALID_ARGUMENT
        );
        let empty = raw::StringSlice {
            data: ptr::null(),
            size: 0,
        };
        assert_eq!(
            raw::lwe_scene_set_property(ptr::null_mut(), empty, empty),
            raw::INVALID_ARGUMENT
        );
        assert_eq!(raw::lwe_scene_stop(ptr::null_mut()), raw::INVALID_ARGUMENT);
        let error = Error::from_status(raw::INVALID_ARGUMENT).unwrap_err();
        std::thread::spawn(|| {
            let mut scene = ptr::null_mut();
            assert_eq!(raw::lwe_scene_destroy(&mut scene), raw::OK);
        })
        .join()
        .unwrap();
        assert_eq!(
            Error::from_status(raw::INVALID_ARGUMENT).unwrap_err(),
            error
        );
    }
}
