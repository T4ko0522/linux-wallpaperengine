use std::{env, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LWE_LEGACY_SCENE_LIB_DIR");
    let directory = PathBuf::from(env::var_os("LWE_LEGACY_SCENE_LIB_DIR").expect(
        "set LWE_LEGACY_SCENE_LIB_DIR to the directory containing the separately built liblegacy-scene.so",
    ));
    assert!(
        directory.is_absolute(),
        "LWE_LEGACY_SCENE_LIB_DIR must be absolute"
    );
    let library = directory.join("liblegacy-scene.so");
    assert!(library.is_file(), "missing {}", library.display());
    println!("cargo:rerun-if-changed={}", library.display());
    println!("cargo:rustc-link-search=native={}", directory.display());
    println!("cargo:rustc-link-lib=dylib=legacy-scene");
}
