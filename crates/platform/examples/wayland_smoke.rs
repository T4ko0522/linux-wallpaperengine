//! Authorized own-surface-only smoke. Never changes monitor or wallpaper settings.
use glow::HasContext;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};
use wallpaperengine_platform::{
    Result,
    wayland::{GpuResources, OutputKey, RenderContext, WaylandHost},
};
struct Resources {
    texture: glow::NativeTexture,
    released: Rc<Cell<bool>>,
}
impl GpuResources for Resources {
    fn release_outputs(&mut self, _: RenderContext<'_>, _: &[OutputKey]) {}
    fn abandon(self) {
        self.released.set(true);
    }
    fn release(self, gl: RenderContext<'_>) {
        unsafe {
            assert!(gl.is_texture(self.texture));
            gl.delete_texture(self.texture);
            assert!(!gl.is_texture(self.texture));
        }
        self.released.set(true);
    }
}
fn wait(
    host: &mut WaylandHost<Resources>,
    predicate: impl Fn(&WaylandHost<Resources>) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate(host) {
        assert!(Instant::now() < deadline, "Wayland timeout");
        for event in host.poll_events()? {
            println!("{event:?}");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
fn paint(
    host: &mut WaylandHost<Resources>,
    key: OutputKey,
    color: [f32; 4],
    expected: [u8; 4],
) -> Result<()> {
    host.render(key, |gl, _, size| {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, size.pixels.0, size.pixels.1);
            gl.clear_color(color[0], color[1], color[2], color[3]);
            gl.clear(glow::COLOR_BUFFER_BIT);
            let mut pixel = [0; 4];
            gl.read_pixels(
                size.pixels.0 - 1,
                size.pixels.1 - 1,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            assert_eq!(pixel, expected);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
        Ok(())
    })?;
    assert!(host.present(key)?);
    Ok(())
}
fn main() -> Result<()> {
    let mut host = WaylandHost::<Resources>::connect(30)?;
    println!("advertised={:?}", host.advertised_protocols());
    let outputs = host.outputs();
    for output in &outputs {
        println!("output={output:?}");
    }
    let names: Vec<_> = outputs.iter().filter_map(|o| o.name.clone()).collect();
    assert!(!names.is_empty(), "named output required");
    let keys: Vec<_> = names
        .iter()
        .map(|n| host.open_smoke(n, (96, 64)))
        .collect::<Result<_>>()?;
    wait(&mut host, |h| {
        keys.iter()
            .all(|k| h.snapshot(*k).and_then(|s| s.size).is_some())
    })?;
    println!("{}", host.graphics_info(keys[0])?);
    let generation = host.generation().unwrap();
    let released = Rc::new(Cell::new(false));
    host.install_resources(keys[0], |gl| {
        let texture = unsafe { gl.create_texture()? };
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        Ok(Resources {
            texture,
            released: released.clone(),
        })
    })?;
    for key in &keys {
        paint(&mut host, *key, [0., 1., 0., 1.], [0, 255, 0, 255])?;
        assert_eq!(host.generation(), Some(generation));
    }
    host.resize_smoke(keys[0], (128, 80))?;
    wait(&mut host, |h| {
        h.snapshot(keys[0])
            .and_then(|s| s.size)
            .is_some_and(|s| s.logical == (128, 80))
            && h.ready_outputs().contains(&keys[0])
    })?;
    paint(&mut host, keys[0], [0., 0., 1., 1.], [0, 0, 255, 255])?;
    assert_eq!(host.drawable_size(keys[0])?, (128, 80));
    // Repeated frame callback/present is bounded and touches only our surfaces.
    for _ in 0..3 {
        wait(&mut host, |h| {
            keys.iter().all(|k| h.ready_outputs().contains(k))
        })?;
        for key in &keys {
            paint(&mut host, *key, [0., 0., 1., 1.], [0, 0, 255, 255])?;
        }
    }
    // A -> B -> A without presenting B must not revive an old rendered frame.
    wait(&mut host, |h| h.ready_outputs().contains(&keys[0]))?;
    host.render(keys[0], |_, _, _| Ok(()))?;
    host.resize_smoke(keys[0], (144, 96))?;
    wait(&mut host, |h| {
        h.snapshot(keys[0])
            .and_then(|s| s.size)
            .is_some_and(|s| s.logical == (144, 96))
    })?;
    host.drawable_size(keys[0])?;
    host.resize_smoke(keys[0], (128, 80))?;
    wait(&mut host, |h| {
        h.snapshot(keys[0])
            .and_then(|s| s.size)
            .is_some_and(|s| s.logical == (128, 80))
    })?;
    assert!(
        host.present(keys[0]).is_err(),
        "native resize invalidates the old frame even after size returns"
    );
    paint(&mut host, keys[0], [0., 0., 1., 1.], [0, 0, 255, 255])?;
    const VERTEX: &str = "#version 330 core\nvoid main(){vec2 p[3]=vec2[3](vec2(-1,-1),vec2(3,-1),vec2(-1,3));gl_Position=vec4(p[gl_VertexID],0,1);}";
    host.prepare(
        VERTEX.into(),
        "#version 330 core\nout vec4 c;void main(){c=vec4(1,0,0,1);}".into(),
    )?;
    let until = Instant::now() + Duration::from_secs(5);
    let program = loop {
        assert!(Instant::now() < until);
        if let Some(program) = host.poll_program()? {
            break program;
        }
        host.poll_events()?;
        std::thread::sleep(Duration::from_millis(2));
    };
    wait(&mut host, |h| {
        keys.iter().all(|k| h.ready_outputs().contains(k))
    })?;
    for key in &keys {
        host.render_program(*key, &program, |gl, program, size| {
            unsafe {
                let vao = gl.create_vertex_array()?;
                gl.bind_vertex_array(Some(vao));
                gl.viewport(0, 0, size.pixels.0, size.pixels.1);
                gl.use_program(Some(program));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                let mut pixel = [0; 4];
                gl.read_pixels(
                    size.pixels.0 - 1,
                    size.pixels.1 - 1,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                gl.use_program(None);
                gl.bind_vertex_array(None);
                gl.delete_vertex_array(vao);
                assert_eq!(pixel, [255, 0, 0, 255]);
                assert_eq!(gl.get_error(), glow::NO_ERROR);
            }
            Ok(())
        })?;
        assert!(host.present(*key)?);
    }
    for key in &keys {
        host.close(*key);
    }
    assert!(
        !released.get(),
        "GPU resources must remain until explicit release"
    );
    assert!(host.render(keys[0], |_, _, _| Ok(())).is_err());
    host.release_retired()?;
    assert!(released.get());
    assert_eq!(host.generation(), None);
    let next = host.open_smoke(&names[0], (64, 48))?;
    assert_ne!(next, keys[0]);
    wait(&mut host, |h| {
        h.snapshot(next).and_then(|s| s.size).is_some()
    })?;
    paint(&mut host, next, [1., 0., 0., 1.], [255, 0, 0, 255])?;
    assert_ne!(host.generation(), Some(generation));
    assert!(
        host.render_program(next, &program, |_, _, _| Ok(()))
            .is_err(),
        "old prepared program rejected"
    );
    host.close(next);
    host.release_retired()?;
    println!(
        "PASS own surfaces: all-output shared context, configure/resize, readback/present, callbacks, GPU release before context teardown, explicit reopen new generation. NOT physical hotplug."
    );
    Ok(())
}
