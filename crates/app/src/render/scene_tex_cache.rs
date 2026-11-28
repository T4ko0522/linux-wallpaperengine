//! Immutable RGBA8 textures shared by live RustScene instances in one GL group.
use super::compositor::{Texture, check_gl};
use glow::HasContext;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
};
use wallpaperengine_platform::{
    Result,
    wayland::{ContextLost, RenderContext},
};
use wallpaperengine_resources::Budget;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SceneTextureKey {
    size: (i32, i32),
    content: [u8; 32],
}

impl SceneTextureKey {
    /// Hash the prepared pixels off the render thread.
    pub(super) fn new(size: (i32, i32), bytes: &[u8]) -> Self {
        Self {
            size,
            content: Sha256::digest(bytes).into(),
        }
    }
}

type Entries = RefCell<BTreeMap<SceneTextureKey, Weak<Image>>>;

#[derive(Default)]
pub(super) struct SceneTextureCache(Rc<Entries>);

struct Image {
    cache: Weak<Entries>,
    key: SceneTextureKey,
    texture: Texture,
}

impl SceneTextureCache {
    pub(super) fn acquire(
        &mut self,
        proof: &RenderContext<'_>,
        key: SceneTextureKey,
        pixels: &[u8],
        budget: &Budget,
    ) -> Result<SceneTextureLease> {
        // A cache hit must charge the caller's ledger throughout its lifetime.
        let shared = budget.shares_ledger(proof.program_gpu_budget());
        if shared && let Some(image) = self.0.borrow().get(&key).and_then(Weak::upgrade) {
            return Ok(SceneTextureLease(image));
        }
        let texture = Texture::image_rgba(proof, key.size, pixels, budget)?;
        let gl = proof.gl();
        let anisotropy = [
            "GL_ARB_texture_filter_anisotropic",
            "GL_EXT_texture_filter_anisotropic",
        ]
        .iter()
        .any(|extension| gl.supported_extensions().contains(*extension));
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, texture.name());
            if anisotropy {
                gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, 8.0);
            }
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR_MIPMAP_LINEAR as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        if let Err(error) = check_gl(gl, "set Image texture filters") {
            if error.is::<ContextLost>() {
                texture.abandon();
            } else {
                texture.release(proof);
            }
            return Err(error);
        }
        let image = Rc::new(Image {
            cache: if shared {
                Rc::downgrade(&self.0)
            } else {
                Weak::new()
            },
            key,
            texture,
        });
        if shared {
            self.0.borrow_mut().insert(key, Rc::downgrade(&image));
        }
        Ok(SceneTextureLease(image))
    }
}

pub(super) struct SceneTextureLease(Rc<Image>);

impl SceneTextureLease {
    pub(super) fn texture(&self) -> &Texture {
        &self.0.texture
    }

    fn into_last_texture(self) -> Option<Texture> {
        let image = Rc::into_inner(self.0)?;
        if let Some(cache) = image.cache.upgrade() {
            cache.borrow_mut().remove(&image.key);
        }
        Some(image.texture)
    }

    pub(super) fn release(self, proof: &RenderContext<'_>) {
        if let Some(texture) = self.into_last_texture() {
            texture.release(proof);
        }
    }

    pub(super) fn abandon(self) {
        if let Some(texture) = self.into_last_texture() {
            texture.abandon();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallpaperengine_platform::wayland::WaylandHost;

    #[test]
    #[ignore = "requires an isolated Wayland display with EGL"]
    fn identical_scene_textures_share_the_allocation_until_the_last_release() -> Result<()> {
        let mut host = WaylandHost::<()>::connect(30)?;
        let budget = Budget::new(8)?;
        host.set_program_gpu_budget(budget.clone())?;
        let output = host.open_offscreen()?;
        host.access_framebuffer_resources(output, |proof, _| {
            let mut cache = SceneTextureCache::default();
            let red = [255, 0, 0, 255];
            let blue = [0, 0, 255, 255];
            let key = SceneTextureKey::new((1, 1), &red);
            let first = cache.acquire(&proof, key, &red, &budget)?;
            let shared = cache.acquire(&proof, key, &red, &budget)?;
            let other =
                cache.acquire(&proof, SceneTextureKey::new((1, 1), &blue), &blue, &budget)?;
            let first_name = first.texture().name().unwrap();
            assert_eq!(shared.texture().name(), Some(first_name));
            assert_ne!(other.texture().name(), Some(first_name));
            assert_eq!(budget.used(), 8);

            let separate = Budget::new(4)?;
            let unshared = cache.acquire(&proof, key, &red, &separate)?;
            assert_ne!(unshared.texture().name(), Some(first_name));
            assert_eq!(separate.used(), 4);
            unshared.release(&proof);
            assert_eq!(separate.used(), 0);

            first.release(&proof);
            assert!(unsafe { proof.is_texture(first_name) });
            assert_eq!(budget.used(), 8);
            let pixels = shared
                .texture()
                .view()
                .read_rgba(&proof, &Budget::default())?;
            assert_eq!(pixels.rgba, red);
            shared.release(&proof);
            assert!(!unsafe { proof.is_texture(first_name) });
            assert_eq!(budget.used(), 4);
            other.release(&proof);
            assert_eq!(budget.used(), 0);
            assert!(cache.0.borrow().is_empty());
            Ok(())
        })
    }
}
