use std::time::{Duration, Instant};
use wallpaperengine_platform::{Extent, Result, X11Output};
const VERTEX: &str = "#version 330 core\nvoid main(){vec2 p[3]=vec2[3](vec2(-1,-1),vec2(3,-1),vec2(-1,3));gl_Position=vec4(p[gl_VertexID],0,1);}";
fn main() -> Result<()> {
    let mut output = X11Output::open_smoke_window(Extent::new(96, 64)?)?;
    println!("{}", output.graphics_info()?);
    output.clear([0., 1., 0., 1.])?;
    assert_eq!(output.read_center()?, [0, 255, 0, 255]);
    output.present()?;
    // Allow the compositor's initial configure to settle before requesting resize.
    for _ in 0..20 {
        output.poll_events()?;
        output.clear([0., 1., 0., 1.])?;
        output.present()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    output.resize(Extent::new(128, 80)?)?;
    let resize_deadline = Instant::now() + Duration::from_secs(2);
    let mut stable = 0;
    while stable < 10 {
        assert!(
            Instant::now() < resize_deadline,
            "native resize timeout: EGL={:?}, X11={:?}",
            output.drawable_extent()?,
            output.extent()
        );
        output.poll_events()?;
        output.clear([0., 0., 1., 1.])?;
        output.present()?;
        if output.drawable_extent()? == Extent::new(128, 80)?
            && output.extent() == Extent::new(128, 80)?
        {
            stable += 1;
        } else {
            stable = 0;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    output.clear([0., 0., 1., 1.])?;
    assert_eq!(output.read_center()?, [0, 0, 255, 255]);
    output.present()?;
    output.prepare(
        VERTEX.into(),
        "#version 330 core\nout vec4 color;void main(){color=vec4(1,0,0,1);}".into(),
    )?;
    assert!(output.prepare(VERTEX.into(), "invalid".into()).is_err());
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pending_frames = 0;
    let ready = loop {
        assert!(Instant::now() < deadline, "preparation timeout");
        assert!(output.poll_events()?);
        if let Some(program) = output.poll_program()? {
            break program;
        }
        output.clear([0., 0., 1., 1.])?;
        output.present()?;
        pending_frames += 1;
        std::thread::sleep(Duration::from_millis(2));
    };
    for _ in 0..20 {
        output.draw_triangle(&ready)?;
        assert_eq!(output.read_center()?, [255, 0, 0, 255]);
        output.present()?;
    }
    println!(
        "clear green + resized blue + shared program red 20/20; pending_frames={pending_frames}; extent={:?}",
        output.extent()
    );
    let retry_deadline = Instant::now() + Duration::from_secs(2);
    while output
        .prepare(
            VERTEX.into(),
            "#version 330 core\nout vec4 color;void main(){color=vec4(0,1,0,1);}".into(),
        )
        .is_err()
    {
        assert!(Instant::now() < retry_deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut replacement_pending_frames = 0;
    let replacement = loop {
        assert!(Instant::now() < retry_deadline);
        if let Some(program) = output.poll_program()? {
            break program;
        }
        output.draw_triangle(&ready)?;
        assert_eq!(output.read_center()?, [255, 0, 0, 255]);
        output.present()?;
        replacement_pending_frames += 1;
    };
    output.draw_triangle(&replacement)?;
    assert_eq!(output.read_center()?, [0, 255, 0, 255]);
    output.present()?;
    output.release_program(&replacement)?;
    println!(
        "success -> success preparation; replacement_pending_frames={replacement_pending_frames}"
    );
    output.close();
    assert!(output.clear([0.; 4]).is_err());
    assert!(output.present().is_err());
    assert!(output.draw_triangle(&ready).is_err());
    drop(output);
    // Shader failure and immediate shutdown both exercise partial resource cleanup.
    let mut failed = X11Output::open_smoke_window(Extent::new(64, 48)?)?;
    failed.prepare("invalid GLSL".into(), "invalid GLSL".into())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline);
        match failed.poll_program() {
            Err(e) => {
                println!("expected compile failure: {e}");
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Ok(Some(_)) => panic!("invalid source accepted"),
        }
    }
    failed.clear([0., 0., 0., 1.])?;
    failed.present()?;
    let retry_deadline = Instant::now() + Duration::from_secs(2);
    while failed
        .prepare(
            VERTEX.into(),
            "#version 330 core\nout vec4 color;void main(){color=vec4(1,0,0,1);}".into(),
        )
        .is_err()
    {
        assert!(Instant::now() < retry_deadline, "worker slot not recovered");
        std::thread::sleep(Duration::from_millis(2));
    }
    let ready = loop {
        assert!(Instant::now() < retry_deadline);
        if let Some(program) = failed.poll_program()? {
            break program;
        }
        failed.clear([0., 0., 0., 1.])?;
        failed.present()?;
    };
    failed.draw_triangle(&ready)?;
    assert_eq!(failed.read_center()?, [255, 0, 0, 255]);
    failed.release_program(&ready)?;
    drop(failed);
    let mut cancelled = X11Output::open_smoke_window(Extent::new(64, 48)?)?;
    cancelled.prepare(
        VERTEX.into(),
        "#version 330 core\nout vec4 color;void main(){color=vec4(1);}".into(),
    )?;
    drop(cancelled);
    println!("compile failure retains rendering; pending preparation shutdown completed");
    Ok(())
}
