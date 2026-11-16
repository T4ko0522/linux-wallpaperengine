fn main() {
    let stb = "../../src/External/stb";
    println!("cargo:rerun-if-changed={stb}/stb_image.h");
    println!("cargo:rerun-if-changed=src/input/embedded_image.c");
    cc::Build::new()
        .include(stb)
        .file("src/input/embedded_image.c")
        .std("c11")
        .flag_if_supported("-Wno-unused-function")
        .compile("lwe_embedded_image");
}
