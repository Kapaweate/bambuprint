use std::{env, fs, path::PathBuf, process::Command};
pub fn link(dir: &str) {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    assert_eq!(
        env::var("HOST").unwrap(),
        env::var("TARGET").unwrap(),
        "Build natively for the target platform"
    );
    println!("cargo:rerun-if-env-changed=BLOOD_CC");
    for file in fs::read_dir(dir).unwrap().flatten() {
        if file.path().extension().is_some_and(|s| s == "blood") {
            println!("cargo:rerun-if-changed={}", file.path().display());
        }
    }
    let status = Command::new("blood")
        .current_dir(dir)
        .args([
            "build",
            "panel",
            "--release",
            "--offline",
            "--emit",
            "staticlib",
            "--emit-header",
        ])
        .arg(out.join("a1_engine.h"))
        .arg("-o")
        .arg(out.join("libpanel.a"))
        .status()
        .expect("Install Blood 0.0.26 on PATH");
    assert!(status.success(), "Blood static build failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=panel");
}
