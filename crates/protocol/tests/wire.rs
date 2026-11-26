use wallpaperengine_protocol::{Error, decode, encode};

const STATUS: &[u8] = br#"{"version":1,"message":{"type":"request","id":"q1","scope":null,"operation":{"op":"status"}}}"#;

#[test]
fn known_status_has_four_byte_big_endian_byte_length() {
    let message = decode(STATUS).unwrap();
    let frame = encode(&message).unwrap();
    assert_eq!(&frame[..4], &(STATUS.len() as u32).to_be_bytes());
    assert_eq!(&frame[4..], STATUS);
}

#[test]
fn unsupported_version_rejected_before_operation_decode() {
    assert!(matches!(
        decode(br#"{"version":2,"message":{"type":"future"}}"#),
        Err(Error::UnsupportedVersion(2))
    ));
}

fn request(operation: &str) -> Vec<u8> {
    format!(r#"{{"version":1,"message":{{"type":"request","id":"r1","scope":{{"boot_id":"b1","client_id":"c1"}},"operation":{operation}}}}}"#).into_bytes()
}

#[test]
fn preview_frames_have_explicit_leases_and_resize_dimensions() {
    for operation in [
        r#"{"op":"preview_frame","session_id":"preview-1","release":{"generation":1,"sequence":12}}"#,
        r#"{"op":"resize_preview","session_id":"preview-1","size":{"width":640,"height":360}}"#,
    ] {
        let message = decode(&request(operation)).unwrap();
        let encoded = encode(&message).unwrap();
        assert_eq!(decode(&encoded[4..]).unwrap(), message);
    }
    assert!(
        decode(&request(
            r#"{"op":"resize_preview","session_id":"p","size":{"width":0,"height":360}}"#
        ))
        .is_err()
    );
}

#[test]
fn select_validates_arguments_before_runtime_dispatch() {
    let valid = r#"{"op":"select","target":{"kind":"independent","outputs":["DP-1"]},"wallpaper":{"source":{"kind":"path","path":"/wallpapers/日本語"},"properties":[]}}"#;
    assert!(decode(&request(valid)).is_ok());
    for bad in [
        valid.replace("DP-1", ""),
        valid.replace("[\"DP-1\"]", "[]"),
        valid.replace("[\"DP-1\"]", "[\"DP-1\",\"DP-1\"]"),
        valid.replace("\"properties\":[]", "\"properties\":[],\"pixels\":[1,2,3]"),
    ] {
        assert!(decode(&request(&bad)).is_err(), "accepted {bad}");
    }
    let no_scope = String::from_utf8(request(valid))
        .unwrap()
        .replace(r#"{"boot_id":"b1","client_id":"c1"}"#, "null");
    assert!(decode(no_scope.as_bytes()).is_err());
}

#[test]
fn dimensions_time_and_finite_properties_are_checked() {
    let screenshot = r#"{"op":"screenshot","wallpaper":{"source":{"kind":"workshop","id":"1234"},"properties":[]},"at_ms":0,"output_path":"/tmp/frame.png","size":{"width":1920,"height":1080}}"#;
    assert!(decode(&request(screenshot)).is_ok());
    for bad in [
        screenshot.replace("\"at_ms\":0", "\"at_ms\":-1"),
        screenshot.replace("\"at_ms\":0", "\"at_ms\":0.5"),
        screenshot.replace("1920", "0"),
        screenshot.replace("1920", "-1"),
        screenshot.replace("1920", "4294967296"),
        screenshot.replace(
            "\"properties\":[]",
            r#""properties":[{"name":"speed","value":{"kind":"number","value":NaN}}]"#,
        ),
        screenshot.replace(
            "\"properties\":[]",
            r#""properties":[{"name":"speed","value":{"kind":"number","value":1e999}}]"#,
        ),
    ] {
        assert!(decode(&request(&bad)).is_err(), "accepted {bad}");
    }
}

#[test]
fn unknown_operations_fields_and_wrong_types_are_errors() {
    for op in [
        r#"{"op":"future"}"#,
        r#"{"op":"status","extra":1}"#,
        r#"{"op":"stop","outputs":false}"#,
    ] {
        assert!(decode(&request(op)).is_err(), "accepted {op}");
    }
    for body in [
        String::from_utf8(STATUS.to_vec())
            .unwrap()
            .replace("\"version\":1", "\"version\":\"1\""),
        String::from_utf8(STATUS.to_vec())
            .unwrap()
            .replace("\"id\":\"q1\"", "\"id\":3"),
        String::from_utf8(STATUS.to_vec())
            .unwrap()
            .replace("\"scope\":null", "\"scope\":null,\"extra\":1"),
        String::from_utf8(STATUS.to_vec())
            .unwrap()
            .replace("\"version\":1", "\"version\":1,\"extra\":1"),
    ] {
        assert!(decode(body.as_bytes()).is_err(), "accepted {body}");
    }
}

#[test]
fn local_construction_cannot_encode_nonfinite_numbers_or_oversized_messages() {
    use wallpaperengine_protocol::*;
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(FiniteNumber::new(value).is_err());
    }
    let message = validate(Message::Rejected {
        id: None,
        error: ProtocolError {
            code: ErrorCode::InvalidArgument,
            message: "x".repeat(MAX_BODY_BYTES),
        },
    })
    .unwrap();
    assert!(matches!(encode(&message), Err(Error::Oversized(_))));
}

#[test]
fn unicode_prefix_counts_bytes_and_duplicate_envelope_fields_are_rejected() {
    let bytes = request(
        r#"{"op":"select","target":{"kind":"independent","outputs":["DP-1"]},"wallpaper":{"source":{"kind":"path","path":"/日本語"},"properties":[]}}"#,
    );
    let frame = encode(&decode(&bytes).unwrap()).unwrap();
    assert_eq!(
        u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize,
        frame.len() - 4
    );
    assert!(frame.len() - 4 > std::str::from_utf8(&frame[4..]).unwrap().chars().count());
    assert!(decode(br#"{"version":1,"version":1,"message":{"type":"request","id":"q","scope":null,"operation":{"op":"status"}}}"#).is_err());
}

#[test]
fn all_mutation_operations_require_a_scope_and_validate_shape() {
    let wallpaper = r#"{"source":{"kind":"path","path":"/wallpaper"},"properties":[]}"#;
    let key = r#"{"scope":{"boot_id":"b","client_id":"c"},"request_id":"r"}"#;
    let operations = vec![
        r#"{"op":"stop","targets":{"kind":"all"}}"#.into(),
        r#"{"op":"resume","targets":{"kind":"outputs","outputs":["DP-1"]}}"#.into(),
        r#"{"op":"retry","targets":{"kind":"all"}}"#.into(),
        format!(r#"{{"op":"cancel","target":{key}}}"#),
        format!(r#"{{"op":"retry_save","target":{key},"generation":2}}"#),
        format!(r#"{{"op":"window","wallpaper":{wallpaper},"geometry":{{"position":null,"size":{{"width":1,"height":1}}}}}}"#),
        format!(r#"{{"op":"open_preview","wallpaper":{wallpaper},"size":{{"width":640,"height":360}},"muted":true}}"#),
        r#"{"op":"close_preview","session_id":"preview"}"#.into(),
        r#"{"op":"set_properties","targets":{"kind":"all"},"properties":[{"name":"speed","value":{"kind":"number","value":1.5}}]}"#.into(),
        r#"{"op":"set_property","targets":{"kind":"outputs","outputs":["DP-1"]},"property":{"name":"speed","value":"1.5"}}"#.into(),
    ];
    for op in operations {
        let body = request(&op);
        assert!(decode(&body).is_ok(), "rejected {op}");
        let unscoped = String::from_utf8(body).unwrap().replacen(
            r#""scope":{"boot_id":"b1","client_id":"c1"}"#,
            r#""scope":null"#,
            1,
        );
        assert!(
            decode(unscoped.as_bytes()).is_err(),
            "accepted unscoped {op}"
        );
    }
}

#[test]
fn preview_is_muted_when_client_omits_audio_preference() {
    use wallpaperengine_protocol::{Message, Operation};
    let decoded = decode(&request(r#"{"op":"open_preview","wallpaper":{"source":{"kind":"path","path":"/preview"},"properties":[]},"size":{"width":640,"height":360}}"#)).unwrap();
    assert!(matches!(
        decoded.message(),
        Message::Request {
            operation: Operation::OpenPreview { muted: true, .. },
            ..
        }
    ));
}
