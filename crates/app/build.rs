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
}
