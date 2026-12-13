use super::*;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct CountingAllocator;
thread_local! {
    static COUNT: Cell<Option<isize>> = const { Cell::new(None) };
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let allocation = unsafe { System.alloc(layout) };
        if !allocation.is_null() {
            let _ = COUNT.try_with(|count| {
                if let Some(bytes) = count.get() {
                    count.set(Some(bytes + layout.size() as isize));
                }
            });
        }
        allocation
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let _ = COUNT.try_with(|count| {
            if let Some(bytes) = count.get() {
                count.set(Some(bytes - layout.size() as isize));
            }
        });
        unsafe { System.dealloc(pointer, layout) };
    }
}

fn assert_no_allocations_left(f: impl FnOnce()) {
    COUNT.with(|count| count.set(Some(0)));
    f();
    let remaining = COUNT.with(|count| count.replace(None)).unwrap();
    assert_eq!(remaining, 0);
}

fn software_context(mpv: &Mpv) -> RenderContext<'_> {
    let mut ctx = ptr::null_mut();
    let mut api = *b"sw\0";
    let mut params = [
        libmpv2_sys::mpv_render_param {
            type_: 1,
            data: api.as_mut_ptr().cast(),
        },
        libmpv2_sys::mpv_render_param {
            type_: 0,
            data: ptr::null_mut(),
        },
    ];
    assert_eq!(
        unsafe {
            libmpv2_sys::mpv_render_context_create(&mut ctx, mpv.ctx.as_ptr(), params.as_mut_ptr())
        },
        0
    );
    RenderContext {
        ctx,
        update_callback_cleanup: None,
        _init_params: Vec::new(),
        _marker: PhantomData,
        _owner: None,
    }
}

#[test]
fn repeated_failed_parameters_release_their_storage() {
    let mpv = Mpv::new().unwrap();
    let context = software_context(&mpv);
    let info = context
        .get_info(RenderParam::<()>::NextFrameInfo(RenderFrameInfo {
            flags: 0,
            target_time: 0,
        }))
        .unwrap();
    assert!(matches!(
        info,
        RenderParam::NextFrameInfo(RenderFrameInfo { flags: 0, .. })
    ));
    // Warm up native calls before counting Rust-owned temporary storage.
    let _ = context.set_parameter(RenderParam::<()>::ICCProfile(Vec::new()));
    assert_no_allocations_left(|| {
        for _ in 0..1000 {
            assert!(
                context
                    .set_parameter(RenderParam::<()>::ICCProfile(vec![0; 32]))
                    .is_err()
            );
            assert!(
                context
                    .set_parameter(RenderParam::<()>::FlipY(true))
                    .is_err()
            );
            assert!(context.get_info(RenderParam::<()>::Depth(8)).is_err());
        }
    });
}

#[test]
fn repeated_next_frame_queries_release_their_storage() {
    let mpv = Mpv::new().unwrap();
    let context = software_context(&mpv);
    assert_no_allocations_left(|| {
        for _ in 0..1000 {
            let info = context
                .get_info(RenderParam::<()>::NextFrameInfo(RenderFrameInfo {
                    flags: 0,
                    target_time: 0,
                }))
                .unwrap();
            assert!(matches!(
                info,
                RenderParam::NextFrameInfo(RenderFrameInfo { flags: 0, .. })
            ));
        }
    });
}

struct Resolver(Arc<AtomicUsize>);
impl Drop for Resolver {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn failed_context_creation_releases_all_parameters_and_the_resolver() {
    let mpv = Mpv::new().unwrap();
    let drops = Arc::new(AtomicUsize::new(0));
    assert_no_allocations_left(|| {
        for _ in 0..100 {
            assert!(
                mpv.create_render_context([
                    RenderParam::ApiType(RenderParamApiType::OpenGl),
                    RenderParam::InitParams(OpenGLInitParams {
                        get_proc_address: |_, _| ptr::null_mut(),
                        ctx: Resolver(Arc::clone(&drops)),
                    }),
                    RenderParam::ICCProfile(vec![1; 32]),
                    RenderParam::AdvancedControl(true),
                    RenderParam::BlockForTargetTime(false),
                    RenderParam::SkipRendering(false),
                ])
                .is_err()
            );
        }
    });
    assert_eq!(drops.load(Ordering::SeqCst), 100);
}

#[test]
fn resolver_is_alive_until_its_retained_parameter_is_dropped() {
    let drops = Arc::new(AtomicUsize::new(0));
    let param = OwnedRenderParam::from(RenderParam::InitParams(OpenGLInitParams {
        get_proc_address: |resolver: &Resolver, name| {
            assert_eq!(resolver.0.load(Ordering::SeqCst), 0);
            assert_eq!(name, "glTest");
            ptr::null_mut()
        },
        ctx: Resolver(Arc::clone(&drops)),
    }));
    let native = unsafe { &*param.raw.data.cast::<libmpv2_sys::mpv_opengl_init_params>() };
    unsafe {
        native.get_proc_address.unwrap()(native.get_proc_address_ctx, c"glTest".as_ptr());
    }
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(param);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn icc_profile_passes_a_byte_array_with_its_length() {
    let param = OwnedRenderParam::from(RenderParam::<()>::ICCProfile(vec![1, 2, 3, 4]));
    let bytes = unsafe { &*param.raw.data.cast::<libmpv2_sys::mpv_byte_array>() };
    assert_eq!(bytes.size, 4);
    assert_eq!(
        unsafe { std::slice::from_raw_parts(bytes.data.cast::<u8>(), bytes.size) },
        [1, 2, 3, 4]
    );
}

#[test]
fn frame_info_retains_all_native_flag_bits() {
    let flags =
        RenderFrameInfoFlag::Present as u64 | RenderFrameInfoFlag::Repeat as u64 | (1 << 40);
    let param = OwnedRenderParam::from(RenderParam::<()>::NextFrameInfo(RenderFrameInfo {
        flags,
        target_time: 123,
    }));
    let info = unsafe { &*param.raw.data.cast::<libmpv2_sys::mpv_render_frame_info>() };
    assert_eq!(info.flags, flags);
    assert_eq!(info.target_time, 123);
}
