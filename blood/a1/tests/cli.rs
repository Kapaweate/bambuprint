//! Run the shipped executable in an empty home with no tools on PATH.
use serde_json::Value;
use std::process::Command;

#[test]
fn disconnected_cli() {
    let home = tempfile::tempdir().unwrap();
    let call = |args: &[&str], code| {
        let out = Command::new(env!("CARGO_BIN_EXE_a1"))
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", home.path())
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["can_start"], false);
        assert!(v["plate_clear"].is_null());
        v
    };
    let cap = call(&["capabilities"], 0);
    assert_eq!(cap["chat_start_enabled"], false);
    assert_eq!(cap["camera_configured"], false);
    assert_eq!(cap["owner_approval_required"], true);
    let observation = call(&["check"], 1);
    for key in ["camera", "status"] {
        assert_eq!(observation[key]["current"], false);
    }
    for args in [
        &["confirm", "x", "y"][..],
        &["plan", "demo", "white", "missing.stl"],
        &["review", "x"],
        &["unknown"],
    ] {
        assert_eq!(call(args, 2)["state"], "INVALID");
    }
    assert_eq!(call(&["disable"], 0)["state"], "DISABLED");
}
