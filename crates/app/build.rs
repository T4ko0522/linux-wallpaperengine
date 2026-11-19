fn main() {
    let stb = "../../src/External/stb";
    let png = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("libpng")
        .expect("libpng is required for screenshots");
    println!("cargo:rerun-if-changed={stb}/stb_image_write.h");
    println!("cargo:rerun-if-changed=src/daemon/capture_image.c");
    cc::Build::new()
        .include(stb)
        .includes(png.include_paths)
        .file("src/daemon/capture_image.c")
        .std("c11")
        .flag_if_supported("-Wno-unused-function")
        .compile("lwe_capture_image");
    // The native archive must precede its PNG dependency for --as-needed links.
    pkg_config::probe_library("libpng").expect("libpng is required for screenshots");
    let freetype = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("freetype2")
        .expect("FreeType is required for Text rasterization");
    let fontconfig = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("fontconfig")
        .expect("Fontconfig is required for system Text fonts");
    println!("cargo:rerun-if-changed=src/render/text_freetype.c");
    cc::Build::new()
        .includes(freetype.include_paths)
        .includes(fontconfig.include_paths)
        .file("src/render/text_freetype.c")
        .std("c11")
        .compile("lwe_text_freetype");
    pkg_config::probe_library("freetype2").expect("FreeType is required for Text rasterization");
    pkg_config::probe_library("fontconfig").expect("Fontconfig is required for system Text fonts");
}
