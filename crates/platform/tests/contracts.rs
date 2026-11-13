use wallpaperengine_platform::Extent;

#[test]
fn rejects_empty_and_unrepresentable_x11_extents() {
    for (w, h) in [(0, 10), (10, 0), (65536, 1), (1, 65536)] {
        assert!(Extent::new(w, h).is_err());
    }
    let size = Extent::new(320, 180).unwrap();
    assert_eq!((size.width(), size.height()), (320, 180));
}
