use legacy_scene::Text;

#[test]
fn text_accepts_utf8_without_nul_terminator_and_rejects_invalid_slices() {
    assert_eq!(Text::new("壁紙").unwrap().as_str(), "壁紙");
    assert_eq!(Text::default().as_str(), "");
    assert!(Text::new("a\0b").is_err());
    let maximum = "a".repeat(1024 * 1024);
    assert!(Text::new(&maximum).is_ok());
    assert!(Text::new(&(maximum + "a")).is_err());
}
