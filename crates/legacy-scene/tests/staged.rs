use legacy_scene::{Plan, PlanOptions, Text};

fn plan() -> Plan {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("tests/rewrite/fixtures/authored-size");
    let assets = project.clone();
    Plan::create(&PlanOptions {
        generation: 7,
        project_directory: Text::new(project.to_str().unwrap()).unwrap(),
        assets_directory: Text::new(assets.to_str().unwrap()).unwrap(),
        properties: &[],
        debug: &Default::default(),
    })
    .unwrap()
}

#[test]
fn cpu_plan_owns_input_and_converts_without_gl_on_worker() {
    let plan = plan();
    std::thread::spawn(move || {
        assert!(plan.count().unwrap() > 0);
        let variant = plan.variant(0).unwrap();
        assert!(variant.contains("variant_id"));
        let conversion = plan.convert(0).unwrap();
        let json = conversion.copy().unwrap();
        assert!(json.contains(&legacy_scene::compiler_identity().unwrap()));
        assert!(json.contains("\"version\":1"));
        assert!(plan.variant(u32::MAX).is_err());
    })
    .join()
    .unwrap();
}

#[test]
fn incomplete_program_set_fails_without_consuming_the_plan() {
    let plan = plan();
    let before = plan.variant(0).unwrap();
    assert!(plan.prepare_programs(1, &[]).is_err());
    assert_eq!(plan.variant(0).unwrap(), before);
}

#[test]
fn owned_program_set_validation_runs_on_cpu_and_preserves_rejected_plan() {
    use legacy_scene::{ErrorKind, ValidatedProgramSet, raw};
    fn worker_data<T: Send + Sync + 'static>() {}
    worker_data::<ValidatedProgramSet>();

    let plan = plan();
    let before = plan.variant(0).unwrap();
    let (plan, error) = std::thread::spawn(move || {
        let error = plan.validate_programs(1, &[]).err().unwrap();
        (plan, error)
    })
    .join()
    .unwrap();
    assert_eq!(error.kind, ErrorKind::Native(raw::INVALID_ARGUMENT));
    assert_eq!(plan.variant(0).unwrap(), before);
}

#[test]
fn concurrent_reads_finish_before_plan_drop_and_conversion_outlives_plan() {
    let plan = plan();
    let conversion = plan.convert(0).unwrap();
    let expected = conversion.copy().unwrap();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    assert!(plan.count().unwrap() > 0);
                    plan.convert(0).unwrap().copy().unwrap()
                })
            })
            .collect();
        for worker in workers {
            assert_eq!(worker.join().unwrap(), expected);
        }
    });
    drop(plan);
    assert_eq!(conversion.copy().unwrap(), expected);
}

#[test]
fn staged_metadata_copies_fit_caller_owned_buffers() {
    use legacy_scene::{Error, ErrorKind, compiler_identity_into, compiler_identity_size, raw};

    fn check(size: usize, expected: &str, copy: impl Fn(&mut [u8]) -> Result<usize, Error>) {
        assert_eq!(size, expected.len() + 1);
        assert_eq!(
            copy(&mut []).unwrap_err().kind,
            ErrorKind::Native(raw::BUFFER_TOO_SMALL)
        );
        let mut short = vec![0xa5; size - 1];
        assert_eq!(
            copy(&mut short).unwrap_err().kind,
            ErrorKind::Native(raw::BUFFER_TOO_SMALL)
        );
        assert!(short.iter().all(|byte| *byte == 0xa5));
        let mut full = vec![0xa5; size + 1];
        assert_eq!(copy(&mut full).unwrap(), size);
        assert_eq!(&full[..size - 1], expected.as_bytes());
        assert_eq!(full[size - 1..], [0, 0xa5]);
    }

    let plan = plan();
    assert!(plan.variant_size(u32::MAX).is_err());
    check(
        plan.variant_size(0).unwrap(),
        &plan.variant(0).unwrap(),
        |buffer| plan.copy_variant_into(0, buffer),
    );
    let conversion = plan.convert(0).unwrap();
    drop(plan);
    check(
        conversion.copy_size().unwrap(),
        &conversion.copy().unwrap(),
        |buffer| conversion.copy_into(buffer),
    );
    check(
        compiler_identity_size().unwrap(),
        &legacy_scene::compiler_identity().unwrap(),
        compiler_identity_into,
    );
}

#[test]
fn native_identity_short_copy_is_unchanged_and_length_includes_nul() {
    use legacy_scene::raw;
    unsafe {
        let mut required = 0;
        assert_eq!(
            raw::lwe_shader_compiler_identity(std::ptr::null_mut(), 0, &mut required),
            raw::OK
        );
        assert!(required > 1);
        let mut short = vec![0x55_u8; required - 1];
        assert_eq!(
            raw::lwe_shader_compiler_identity(
                short.as_mut_ptr().cast(),
                short.len(),
                &mut required
            ),
            raw::BUFFER_TOO_SMALL
        );
        assert!(short.iter().all(|b| *b == 0x55));
        let mut full = vec![0_u8; required];
        assert_eq!(
            raw::lwe_shader_compiler_identity(full.as_mut_ptr().cast(), full.len(), &mut required),
            raw::OK
        );
        assert_eq!(full.pop(), Some(0));
        assert_eq!(
            String::from_utf8(full).unwrap(),
            legacy_scene::compiler_identity().unwrap()
        );
    }
}

#[test]
fn variant_and_conversion_use_caller_owned_nul_terminated_copies() {
    use legacy_scene::raw;
    use std::{ffi::c_char, ptr};
    fn copy_contract(mut copy: impl FnMut(*mut c_char, usize, *mut usize) -> i32) -> Vec<u8> {
        let mut required = 0;
        assert_eq!(copy(ptr::null_mut(), 0, &mut required), raw::OK);
        let mut short = vec![0x55_u8; required - 1];
        assert_eq!(
            copy(short.as_mut_ptr().cast(), short.len(), &mut required),
            raw::BUFFER_TOO_SMALL
        );
        assert!(short.iter().all(|b| *b == 0x55));
        let mut full = vec![0; required];
        assert_eq!(
            copy(full.as_mut_ptr().cast(), full.len(), &mut required),
            raw::OK
        );
        assert_eq!(full.len(), required);
        assert_eq!(full.pop(), Some(0));
        assert!(!full.contains(&0));
        full
    }
    unsafe {
        let mut handle = ptr::null_mut();
        {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/rewrite/fixtures/authored-size");
            let path = path.to_str().unwrap();
            let path = raw::StringSlice {
                data: path.as_ptr().cast(),
                size: path.len(),
            };
            let options = raw::PlanOptions {
                struct_size: size_of::<raw::PlanOptions>() as u32,
                abi_version: raw::PLAN_VERSION,
                generation: 7,
                project_directory: path,
                assets_directory: path,
                properties: ptr::null(),
                property_count: 0,
                debug: std::mem::zeroed(),
            };
            assert_eq!(raw::lwe_scene_plan_create(&options, &mut handle), raw::OK);
        }
        let variant = copy_contract(|b, c, r| raw::lwe_scene_plan_copy_variant(handle, 0, b, c, r));
        assert!(String::from_utf8(variant).unwrap().contains("variant_id"));
        let mut conversion = ptr::null_mut();
        assert_eq!(
            raw::lwe_scene_plan_convert(handle, 0, &mut conversion),
            raw::OK
        );
        assert_eq!(raw::lwe_scene_plan_destroy(&mut handle), raw::OK);
        assert!(handle.is_null());
        let output = copy_contract(|b, c, r| raw::lwe_shader_conversion_copy(conversion, b, c, r));
        assert_eq!(raw::lwe_shader_conversion_destroy(&mut conversion), raw::OK);
        assert!(conversion.is_null());
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("compiler_identity")
        );
    }
}

#[test]
fn failed_cpu_construction_returns_owned_error_and_cleans_null_outputs() {
    use legacy_scene::{Error, raw};
    use std::ptr;
    unsafe {
        let mut plan = ptr::dangling_mut();
        let status = raw::lwe_scene_plan_create(ptr::null(), &mut plan);
        assert_eq!(status, raw::INVALID_ARGUMENT);
        assert!(plan.is_null());
        let error = Error::from_status(status).unwrap_err();
        let message = error.message.clone();
        let mut conversion = ptr::dangling_mut();
        assert_eq!(
            raw::lwe_scene_plan_convert(ptr::null(), 0, &mut conversion),
            raw::INVALID_ARGUMENT
        );
        assert!(conversion.is_null());
        let mut programs = ptr::dangling_mut();
        assert_eq!(
            raw::lwe_scene_program_set_prepare(ptr::null(), 1, ptr::null(), 0, &mut programs),
            raw::INVALID_ARGUMENT
        );
        assert!(programs.is_null());
        assert_eq!(raw::lwe_scene_plan_destroy(&mut plan), raw::OK);
        assert_eq!(raw::lwe_shader_conversion_destroy(&mut conversion), raw::OK);
        assert_eq!(raw::lwe_scene_program_set_destroy(&mut programs), raw::OK);
        assert_eq!(error.message, message);
        assert!(!error.message.is_empty());
    }
}

#[test]
fn project_structure_uses_the_native_printer_without_shader_planning() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = root.join("tests/rewrite/fixtures/authored-size");
    let dump = Plan::project_structure(&PlanOptions {
        generation: 0,
        project_directory: Text::new(path.to_str().unwrap()).unwrap(),
        assets_directory: Text::new(path.to_str().unwrap()).unwrap(),
        properties: &[],
        debug: &Default::default(),
    })
    .unwrap();
    assert_eq!(dump.count().unwrap(), 0);
    assert!(dump.convert(0).is_err());
    let structure = dump.structure().unwrap();
    assert!(structure.starts_with("Scene wallpaper:"));
    assert!(structure.contains("Objects count: 1"), "{structure}");
}
