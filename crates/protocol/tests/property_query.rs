use wallpaperengine_protocol::*;
fn request(query: serde_json::Value, scope: bool) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"version":1,"message":{"type":"request","id":"q","scope":if scope { serde_json::json!({"boot_id":"b","client_id":"c"}) } else { serde_json::Value::Null },"operation":{"op":"list_properties","query":query}}})).unwrap()
}
#[test]
fn project_query_requires_scope_and_preserves_raw_input() {
    let q = serde_json::json!({"caller_directory":"/caller","source":{"kind":"path","path":"/fixture"},"assets_override":"/assets","raw_properties":[{"name":"text","value":"1 2 3"}]});
    let message = decode(&request(q.clone(), true)).unwrap();
    assert_eq!(decode(&encode(&message).unwrap()[4..]).unwrap(), message);
    assert!(decode(&request(q.clone(), false)).is_err());
    let mut duplicate = q.clone();
    duplicate["raw_properties"]
        .as_array_mut()
        .unwrap()
        .push(q["raw_properties"][0].clone());
    assert!(decode(&request(duplicate, true)).is_err());
    let mut playlist = q;
    playlist["source"] = serde_json::json!({"kind":"playlist","name":"p","catalog_path":"/config"});
    assert!(decode(&request(playlist, true)).is_err());
}
#[test]
fn query_paths_are_absolute_and_wire_body_is_bounded() {
    let base = serde_json::json!({"caller_directory":"/caller","source":{"kind":"path","path":"/project"},"assets_override":"/assets","raw_properties":[]});
    for field in ["caller_directory", "assets_override"] {
        let mut q = base.clone();
        q[field] = serde_json::json!("relative");
        assert!(decode(&request(q, true)).is_err());
    }
    let mut q = base.clone();
    q["source"]["path"] = serde_json::json!("relative");
    assert!(decode(&request(q, true)).is_err());
    let mut q = base;
    q["raw_properties"] = serde_json::json!([{"name":"x","value":"x".repeat(MAX_BODY_BYTES)}]);
    assert!(matches!(
        decode(&request(q, true)),
        Err(Error::Oversized(_))
    ));
}
#[test]
fn raw_query_values_share_nul_and_escaped_aggregate_limits_with_wallpaper() {
    let base = serde_json::json!({"caller_directory":"/caller","source":{"kind":"path","path":"/project"},"assets_override":null,"raw_properties":[{"name":"x","value":"before\u{0}after"}]});
    assert!(decode(&request(base, true)).is_err());
    let message = |values: Vec<RawProperty>| Message::Request {
        id: RequestId::new("r").unwrap(),
        scope: Some(ClientScope {
            boot_id: BootId::new("b").unwrap(),
            client_id: ClientId::new("c").unwrap(),
        }),
        operation: Box::new(Operation::ListProperties {
            query: ProjectQuery {
                caller_directory: FilePath::new("/caller").unwrap(),
                source: ProjectSource::Path {
                    path: FilePath::new("/project").unwrap(),
                },
                assets_override: None,
                raw_properties: values,
            },
        }),
    };
    let raw = |name: &str, count| RawProperty {
        name: PropertyName::new(name).unwrap(),
        value: "\u{1}".repeat(count),
    };
    assert!(
        validate(message(vec![
            raw("x", MAX_BODY_BYTES / 12 + 1),
            raw("y", MAX_BODY_BYTES / 12 + 1)
        ]))
        .is_err()
    );
    let valid = validate(message(vec![raw("x", MAX_BODY_BYTES / 6 - 1000)])).unwrap();
    assert!(decode(&encode(&valid).unwrap()[4..]).is_ok());
}
