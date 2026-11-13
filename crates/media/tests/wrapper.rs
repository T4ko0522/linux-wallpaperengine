use libmpv2::{Mpv, render::FBO};
#[test]
fn fbo_matches_four_int_c_layout() {
    assert_eq!(std::mem::size_of::<FBO>(), 16);
    assert_eq!(std::mem::align_of::<FBO>(), 4);
    assert_eq!(std::mem::offset_of!(FBO, fbo), 0);
    assert_eq!(std::mem::offset_of!(FBO, width), 4);
    assert_eq!(std::mem::offset_of!(FBO, height), 8);
    assert_eq!(std::mem::offset_of!(FBO, internal_format), 12);
}
#[test]
fn dropping_named_and_unnamed_clients_preserves_primary() {
    let mpv = Mpv::with_initializer(|init| {
        for (k, v) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("clipboard-backends", ""),
            ("vo", "null"),
            ("ao", "null"),
            ("volume", "0"),
        ] {
            init.set_option(k, v)?;
        }
        Ok(())
    })
    .unwrap();
    for name in [None, Some("secondary")] {
        let client = mpv.create_client(name).unwrap();
        client.set_property("volume", 21.0).unwrap();
        drop(client);
        assert_eq!(mpv.get_property::<f64>("volume").unwrap(), 21.0);
    }
}
#[test]
fn dropping_primary_before_secondary_keeps_core_usable() {
    let mpv = Mpv::with_initializer(|init| {
        for (k, v) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("clipboard-backends", ""),
            ("vo", "null"),
            ("ao", "null"),
        ] {
            init.set_option(k, v)?;
        }
        Ok(())
    })
    .unwrap();
    let child = mpv.create_client(None).unwrap();
    drop(mpv);
    child.set_property("volume", 0.0).unwrap();
    assert_eq!(child.get_property::<f64>("volume").unwrap(), 0.0);
    drop(child);
}
