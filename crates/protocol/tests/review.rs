use wallpaperengine_protocol::*;
fn request(operation: &str) -> Vec<u8> {
    format!(r#"{{"version":1,"message":{{"type":"request","id":"r1","scope":{{"boot_id":"b","client_id":"c"}},"operation":{operation}}}}}"#).into_bytes()
}
#[test]
fn window_geometry_preserves_negative_positions() {
    let bytes = request(
        r#"{"op":"window","wallpaper":{"source":{"kind":"path","path":"/wallpaper"},"properties":[]},"geometry":{"position":{"x":-1920,"y":-1080},"size":{"width":1920,"height":1080}}}"#,
    );
    let validated = decode(&bytes).unwrap();
    let encoded = encode(&validated).unwrap();
    let json = std::str::from_utf8(&encoded[4..]).unwrap();
    assert!(json.contains(r#""x":-1920,"y":-1080"#));
}
#[test]
fn selection_requires_explicit_session_ownership_mode() {
    for mode in ["independent", "span"] {
        let bytes = request(&format!(
            r#"{{"op":"select","target":{{"kind":"{mode}","outputs":["DP-1","DP-2"]}},"wallpaper":{{"source":{{"kind":"path","path":"/wallpaper"}},"properties":[]}}}}"#
        ));
        let validated = decode(&bytes).unwrap();
        assert_eq!(
            decode(&encode(&validated).unwrap()[4..]).unwrap(),
            validated
        );
    }
    assert!(decode(&request(r#"{"op":"select","outputs":["DP-1"],"wallpaper":{"source":{"kind":"path","path":"/wallpaper"},"properties":[]}}"#)).is_err());
}
#[test]
fn opaque_ids_have_a_byte_bound_without_limiting_paths_or_property_names() {
    assert!(RequestId::new("r".repeat(128)).is_ok());
    assert!(RequestId::new("r".repeat(129)).is_err());
    assert!(BootId::new("b".repeat(129)).is_err());
    assert!(ClientId::new("c".repeat(129)).is_err());
    assert!(SessionId::new("s".repeat(129)).is_err());
    assert!(RequestId::new("é".repeat(64)).is_ok());
    assert!(RequestId::new("é".repeat(65)).is_err());
    assert!(FilePath::new("p".repeat(1024)).is_ok());
    assert!(PropertyName::new("p".repeat(1024)).is_ok());
    let valid = String::from_utf8(request(r#"{"op":"status"}"#)).unwrap();
    let too_long = valid.replace("\"r1\"", &format!("\"{}\"", "r".repeat(129)));
    assert!(decode(too_long.as_bytes()).is_err());
}
