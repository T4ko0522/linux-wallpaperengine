use glow::HasContext;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use wallpaperengine_platform::{
    Extent, Result, X11Output,
    gpu_cache::{CacheLimits, ProgramArtifact, ProgramLease, ProgramRequest},
    reflection::ProgramStorage,
};
fn artifact(key: &str) -> Arc<ProgramArtifact> {
    artifact_in(key, &wallpaperengine_resources::Budget::default())
}
fn artifact_in(key: &str, budget: &wallpaperengine_resources::Budget) -> Arc<ProgramArtifact> {
    let charge = budget.reserve(4096).unwrap();
    ProgramArtifact::new(budget, key.into(),
        "#version 330 core\nlayout(location=0) in vec2 position; uniform vec2 offset[2]; void main(){gl_Position=vec4(position+offset[0]+offset[1],0,1);}".into(),
        "#version 330 core\nuniform vec4 tint; layout(location=0) out vec4 color; void main(){color=tint;}".into(),
        "{}".into(), vec!["color".into()], charge).unwrap()
}
fn ready(host: &mut X11Output, r: &ProgramRequest) -> Result<ProgramLease> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        host.poll_program_cache()?;
        if let Some(result) = r.poll() {
            return result.map_err(Into::into);
        }
        if Instant::now() > deadline {
            return Err("timeout".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn settle(host: &mut X11Output) -> Result<()> {
    for _ in 0..5 {
        host.poll_program_cache()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
fn draw(host: &X11Output, lease: &ProgramLease, color: [f32; 4]) -> Result<()> {
    host.with_program_lease(lease, |gl, completed| unsafe {
        let program = glow::NativeProgram(std::num::NonZeroU32::new(completed.program()?).unwrap());
        let vao = gl.create_vertex_array()?;
        let vbo = gl.create_buffer()?;
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        let data: [f32; 6] = [-1., -1., 3., -1., -1., 3.];
        gl.buffer_data_u8_slice(
            glow::ARRAY_BUFFER,
            std::slice::from_raw_parts(data.as_ptr().cast(), 24),
            glow::STATIC_DRAW,
        );
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
        gl.use_program(Some(program));
        gl.uniform_4_f32_slice(gl.get_uniform_location(program, "tint").as_ref(), &color);
        gl.uniform_2_f32_slice(
            gl.get_uniform_location(program, "offset[0]").as_ref(),
            &[0.; 4],
        );
        gl.viewport(0, 0, 16, 16);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        gl.use_program(None);
        gl.bind_vertex_array(None);
        gl.delete_buffer(vbo);
        gl.delete_vertex_array(vao);
        Ok(())
    })
}
#[test]
fn artifact_bounds_and_source_estimate() {
    let a = artifact("content");
    assert!(a.estimated_program_bytes() > 0);
    assert!(a.retained_bytes() > a.estimated_program_bytes());
    let budget = wallpaperengine_resources::Budget::default();
    assert!(
        ProgramArtifact::new(
            &budget,
            "".into(),
            String::from(""),
            String::from(""),
            String::from("{}"),
            vec![],
            budget.reserve(1 << 20).unwrap()
        )
        .is_err()
    );
}
#[test]
#[ignore = "authorized own 16px Xwayland surface, actual shared GL compile/reflection/cache"]
fn cache_leases_reflection_limits_and_cancellation() -> Result<()> {
    let mut host = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    println!("{}", host.graphics_info()?);
    let input = artifact("pair-1");
    let a = host.request_program(input.clone())?;
    let cancelled = host.request_program(input.clone())?;
    let b = host.request_program(input.clone())?;
    host.poll_program_cache()?;
    host.configure_program_cache(CacheLimits {
        in_use_bytes: 1,
        ..Default::default()
    })?;
    host.configure_program_cache(CacheLimits::default())?;
    cancelled.cancel();
    let first = ready(&mut host, &a)?;
    let second = ready(&mut host, &b)?;
    assert!(cancelled.is_acknowledged());
    assert!(cancelled.poll().is_none());
    let completed = first.completed()?;
    let native = completed.program()?;
    let reflection = completed.reflection();
    let offset = reflection
        .connections()
        .iter()
        .find(|c| c.name == "offset[0]")
        .unwrap();
    assert_eq!(
        (offset.storage, offset.gl_type, offset.array_size),
        (ProgramStorage::Uniform, glow::FLOAT_VEC2, 2)
    );
    assert!(offset.location >= 0);
    let attribute = reflection
        .connections()
        .iter()
        .find(|c| c.name == "position")
        .unwrap();
    assert_eq!(
        (
            attribute.storage,
            attribute.gl_type,
            attribute.array_size,
            attribute.location
        ),
        (ProgramStorage::Attribute, glow::FLOAT_VEC2, 1, 0)
    );
    assert_eq!(reflection.fragment_outputs()[0].location, 0);
    println!("reflection={}", reflection.native_json());
    assert_eq!(second.completed()?.program()?, native);
    draw(&host, &first, [1., 0., 0., 1.])?;
    assert_eq!(host.read_center()?[0], 255);
    drop(first);
    settle(&mut host)?;
    draw(&host, &second, [0., 1., 0., 1.])?;
    assert_eq!(host.read_center()?[1], 255);
    let hit = host.request_program(input.clone())?;
    let third = ready(&mut host, &hit)?;
    assert_eq!(host.program_cache_stats().compile_jobs, 1);
    assert_eq!(host.program_cache_stats().shader_compile_calls, 2);
    assert_eq!(host.program_cache_stats().program_link_calls, 1);
    let limits = CacheLimits {
        in_use_bytes: 0,
        unused_programs: 0,
        ..Default::default()
    };
    host.configure_program_cache(limits)?;
    assert!(host.request_program(artifact("new")).is_err());
    draw(&host, &second, [0., 0., 1., 1.])?;
    drop(second);
    drop(third);
    settle(&mut host)?;
    assert_eq!(host.program_cache_stats().deleted_programs, 1);
    {
        let borrowed = host.borrow_gl()?;
        assert!(!unsafe {
            borrowed.gl().is_program(glow::NativeProgram(
                std::num::NonZeroU32::new(native).unwrap(),
            ))
        });
    }
    host.configure_program_cache(CacheLimits {
        requests: 2,
        ..Default::default()
    })?;
    let a = host.request_program(input.clone())?;
    let b = host.request_program(input.clone())?;
    assert!(host.request_program(input.clone()).is_err());
    host.poll_program_cache()?;
    a.cancel();
    b.cancel();
    assert!(!a.is_acknowledged());
    let deadline = Instant::now() + Duration::from_secs(10);
    while !a.is_acknowledged() {
        host.poll_program_cache()?;
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(b.is_acknowledged());
    assert!(a.poll().is_none());
    settle(&mut host)?;
    let hit = host.request_program(input.clone())?;
    let lease = ready(&mut host, &hit)?;
    assert_eq!(host.program_cache_stats().compile_jobs, 2);
    let foreign = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    assert!(foreign.with_program_lease(&lease, |_, _| Ok(())).is_err());
    drop(foreign);
    drop(lease);
    settle(&mut host)?;
    println!("stats={:?}", host.program_cache_stats());
    Ok(())
}

#[test]
#[ignore = "authorized own Xwayland surfaces, cache budget/LRU/worker failure"]
fn eviction_bytes_and_worker_failure() -> Result<()> {
    let mut host = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    let input = artifact("one");
    host.configure_program_cache(CacheLimits {
        queue_bytes: input.retained_bytes() - 1,
        ..Default::default()
    })?;
    assert!(host.request_program(input.clone()).is_err());
    host.configure_program_cache(CacheLimits {
        in_use_bytes: input.estimated_program_bytes() - 1,
        ..Default::default()
    })?;
    assert!(host.request_program(input.clone()).is_err());
    host.configure_program_cache(CacheLimits::default())?;
    let r = host.request_program(input.clone())?;
    let one = ready(&mut host, &r)?;
    let one_native = one.completed()?.program()?;
    drop(one);
    settle(&mut host)?;
    let r = host.request_program(artifact("two"))?;
    let two = ready(&mut host, &r)?;
    let two_native = two.completed()?.program()?;
    drop(two);
    settle(&mut host)?;
    let r = host.request_program(input)?;
    let one = ready(&mut host, &r)?;
    drop(one);
    host.configure_program_cache(CacheLimits {
        unused_programs: 1,
        ..Default::default()
    })?;
    {
        let gl = host.borrow_gl()?;
        unsafe {
            assert!(gl.gl().is_program(glow::NativeProgram(
                std::num::NonZeroU32::new(one_native).unwrap()
            )));
            assert!(!gl.gl().is_program(glow::NativeProgram(
                std::num::NonZeroU32::new(two_native).unwrap()
            )));
        }
    }
    // Metadata pressure must evict idle contents rather than permanently refuse misses.
    let metadata = host.program_cache_stats().metadata_bytes;
    host.configure_program_cache(CacheLimits {
        metadata_bytes: metadata,
        ..Default::default()
    })?;
    let deleted = host.program_cache_stats().deleted_programs;
    let budget = wallpaperengine_resources::Budget::default();
    let impossible = ProgramArtifact::new(
        &budget,
        "too-large".into(),
        "x".repeat(metadata + 1),
        String::from(""),
        String::from("{}"),
        vec![],
        budget.reserve(1 << 20).unwrap(),
    )?;
    assert!(host.request_program(impossible).is_err());
    assert_eq!(host.program_cache_stats().deleted_programs, deleted);
    let r = host.request_program(artifact("new"))?;
    let new = ready(&mut host, &r)?;
    drop(new);
    settle(&mut host)?;
    host.configure_program_cache(CacheLimits::default())?;
    let budget = wallpaperengine_resources::Budget::default();
    let invalid = ProgramArtifact::new(
        &budget,
        "bad".into(),
        String::from("not valid GLSL"),
        String::from("bad"),
        String::from("{}"),
        vec![],
        budget.reserve(1 << 20).unwrap(),
    )?;
    let r = host.request_program(invalid)?;
    assert!(ready(&mut host, &r).is_err());
    settle(&mut host)?;
    let r = host.request_program(artifact("recovery"))?;
    let recovered = ready(&mut host, &r)?;
    draw(&host, &recovered, [1., 0., 0., 1.])?;
    drop(recovered);
    println!("LRU/failure stats={:?}", host.program_cache_stats());
    Ok(())
}
#[test]
#[ignore = "ordinary prepared lease invalidates safely when its host is destroyed"]
fn ordinary_lease_survives_only_as_invalid_metadata() -> Result<()> {
    let mut host = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    let r = host.request_program(artifact("live"))?;
    let lease = ready(&mut host, &r)?;
    let reference = lease.completed()?;
    drop(host);
    assert!(reference.program().is_err());
    assert!(lease.completed().is_err());
    drop(lease);
    Ok(())
}

#[test]
#[ignore = "authorized own two 16px Xwayland surfaces; shared CPU/GPU accounting"]
fn shared_ledgers_retire_gpu_but_keep_cpu_snapshots() -> Result<()> {
    use wallpaperengine_resources::Budget;
    let cpu = Budget::default();
    let input = artifact_in("ledger", &cpu);
    let artifact_bytes = cpu.used();
    let gpu = Budget::new(input.estimated_program_bytes())?;
    let mut first = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    let mut second = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    first.set_program_gpu_budget(gpu.clone())?;
    second.set_program_gpu_budget(gpu.clone())?;
    let request = first.request_program(input.clone())?;
    let duplicate = first.request_program(input.clone())?;
    assert_eq!(gpu.used(), input.estimated_program_bytes());
    assert!(second.request_program(input.clone()).is_err());
    duplicate.cancel();
    gpu.set_limit(1)?;
    let lease = ready(&mut first, &request)?;
    gpu.set_limit(input.estimated_program_bytes())?;
    assert!(duplicate.is_acknowledged());
    let retained = cpu.used();
    assert!(retained > artifact_bytes);
    let snapshot = lease.completed()?.cpu_snapshot()?;
    let clone = lease.clone();
    let hit = first.request_program(input.clone())?.poll().unwrap()?;
    assert_eq!(cpu.used(), retained);
    assert_eq!(gpu.used(), input.estimated_program_bytes());
    drop(hit);
    drop(clone);
    drop(lease);
    settle(&mut first)?;
    assert_eq!(gpu.used(), 0);
    assert_eq!(cpu.used(), retained); // idle metadata remains charged
    let texture = gpu.reserve(input.estimated_program_bytes())?;
    assert!(first.request_program(input.clone()).is_err());
    drop(texture);
    let request = first.request_program(input.clone())?;
    let lease = ready(&mut first, &request)?;
    let request = first.request_program(input.clone())?;
    drop(request.poll().unwrap()?);
    gpu.set_limit(1)?;
    assert!(second.request_program(input.clone()).is_err());
    assert_eq!(gpu.used(), input.estimated_program_bytes());
    drop(input);
    drop(first);
    assert_eq!(gpu.used(), 0);
    assert!(lease.completed().is_err());
    assert_eq!(cpu.used(), retained);
    drop(lease);
    assert_eq!(cpu.used(), retained);
    std::thread::spawn(move || drop(snapshot)).join().unwrap();
    assert_eq!(cpu.used(), 0);
    Ok(())
}
#[test]
#[ignore = "authorized own 16px Xwayland surface; reflection admission and unpublished cleanup"]
fn reflection_budget_failure_reclaims_unpublished_program() -> Result<()> {
    use wallpaperengine_resources::Budget;
    let cpu = Budget::default();
    let input = artifact_in("reflection-pressure", &cpu);
    let artifact_bytes = cpu.used();
    cpu.set_limit(artifact_bytes)?;
    let gpu = Budget::new(input.estimated_program_bytes())?;
    let mut host = X11Output::open_smoke_window(Extent::new(16, 16)?)?;
    host.set_program_gpu_budget(gpu.clone())?;
    let request = host.request_program(input.clone())?;
    assert!(
        matches!(ready(&mut host, &request), Err(error) if error.to_string().contains("budget"))
    );
    settle(&mut host)?;
    assert_eq!(cpu.used(), artifact_bytes);
    assert_eq!(gpu.used(), 0);
    assert_eq!(host.program_cache_stats().program_link_calls, 1);
    assert_eq!(host.program_cache_stats().unpublished_deleted_programs, 1);
    assert_eq!(host.program_cache_stats().reflection_name_queries, 0);
    cpu.set_limit(1 << 20)?;
    let request = host.request_program(input.clone())?;
    let lease = ready(&mut host, &request)?;
    assert!(lease.completed().is_ok());
    drop(input);
    drop(host);
    assert!(cpu.used() > 0);
    drop(lease);
    assert_eq!(cpu.used(), 0);
    assert_eq!(gpu.used(), 0);
    Ok(())
}
