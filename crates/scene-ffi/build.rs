use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LWE_SCENE_NATIVE_LIB_DIR");
    let directory = PathBuf::from(env::var_os("LWE_SCENE_NATIVE_LIB_DIR").expect(
        "set LWE_SCENE_NATIVE_LIB_DIR to the directory containing the separately built libscene-native.so",
    ));
    assert!(
        directory.is_absolute(),
        "LWE_SCENE_NATIVE_LIB_DIR must be absolute"
    );
    let library = directory.join("libscene-native.so");
    assert!(library.is_file(), "missing {}", library.display());
    println!("cargo:rerun-if-changed={}", library.display());
    println!("cargo:rustc-link-search=native={}", directory.display());
    println!("cargo:rustc-link-lib=dylib=scene-native");
}
