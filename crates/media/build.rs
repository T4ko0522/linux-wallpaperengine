fn main() {
    println!("cargo:rerun-if-changed=src/audio_runtime.c");
    println!("cargo:rerun-if-changed=src/audio_runtime.h");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    let pkg = std::env::var_os("PKG_CONFIG").unwrap_or_else(|| "pkg-config".into());
    let output = std::process::Command::new(pkg)
        .args(["--cflags", "--libs", "sdl2"])
        .output()
        .expect("Nix-provided pkg-config required");
    assert!(output.status.success(), "Nix-provided SDL2 required");
    let flags = String::from_utf8(output.stdout).expect("SDL2 flags must be UTF-8");
    let mut audio = cc::Build::new();
    audio.file("src/audio_runtime.c").std("c11");
    let mut libraries = Vec::new();
    for flag in flags.split_whitespace() {
        if let Some(path) = flag.strip_prefix("-I") {
            audio.include(path);
        } else if let Some(path) = flag.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={path}");
        } else if let Some(lib) = flag.strip_prefix("-l") {
            libraries.push(lib);
        } else {
            audio.flag(flag);
        }
    }
    audio.compile("lwe_audio_runtime");
    for library in libraries {
        println!("cargo:rustc-link-lib={library}");
    }
    const SOURCE: &str = "src/web/spawn.c";
    println!("cargo:rerun-if-changed={SOURCE}");
    cc::Build::new()
        .file(SOURCE)
        .std("c11")
        .compile("lwe_web_spawn");
}
