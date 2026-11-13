use wallpaperengine_platform::wayland::{RenderBinding, RenderContext};
#[test]
fn binding_outlives_a_short_render_callback_without_extending_context_borrow() {
    let _: fn(&RenderContext<'_>) -> RenderBinding = |proof| proof.binding();
    let _: fn(&RenderBinding, &RenderContext<'_>) -> wallpaperengine_platform::Result<()> =
        RenderBinding::validate;
}
