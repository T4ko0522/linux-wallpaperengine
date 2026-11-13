use wallpaperengine_platform::{BorrowedGl, X11Output};

// Type-check the borrow seam without requiring a display in ordinary tests.
#[test]
fn current_borrow_is_tied_to_output() {
    let _: for<'a> fn(&'a mut X11Output) -> wallpaperengine_platform::Result<BorrowedGl<'a>> =
        X11Output::borrow_gl;
}
