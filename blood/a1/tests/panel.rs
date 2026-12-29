//! Black-box parity for the standalone viewer. No device or network access.
use regex::Regex;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn run(exe: &Path, input: &[u8], args: &[&str], success: bool) -> String {
    let mut p = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut pipe = p.stdin.take().unwrap();
    let out = std::thread::scope(|s| {
        s.spawn(move || {
            let r = pipe.write_all(input);
            if success {
                r.unwrap()
            }
        });
        p.wait_with_output().unwrap()
    });
    assert_eq!(out.status.success(), success);
    if !success {
        assert!(out.stdout.is_empty());
        assert!(out.status.code().is_some());
    }
    String::from_utf8(out.stdout).unwrap()
}
fn compare(exe: &Path, input: &str) -> Vec<Value> {
    let plain = run(exe, input.as_bytes(), &[], true);
    let color = run(exe, input.as_bytes(), &["--color"], true);
    let machine = run(exe, input.as_bytes(), &["--json"], true);
    assert!(!plain.contains('\x1b') && !machine.contains('\x1b'));
    assert_eq!(
        Regex::new(r"\x1b\[[0-9;]+m")
            .unwrap()
            .replace_all(&color, ""),
        plain
    );
    let rows: Vec<Value> = machine
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), input.lines().count());
    assert_eq!(
        rows.iter()
            .map(|r| format!("{}\n", r["display"].as_str().unwrap()))
            .collect::<String>(),
        plain
    );
    assert!(
        rows.iter()
            .all(|r| r["source"] == "snapshot" && r["can_start"] == false)
    );
    rows
}
#[test]
fn viewer_matrix() {
    let folder = tempfile::tempdir().unwrap();
    let panel = folder.path().join("panel");
    assert!(
        Command::new("blood")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())
            .args(["build", "--offline", "--release", "-o"])
            .arg(&panel)
            .status()
            .unwrap()
            .success()
    );
    let examples = include_str!("../../examples/snapshots.jsonl");
    let mut cases: Vec<Value> = examples
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let seed = cases[0].clone();
    let states = [
        "RUNNING", "PREPARE", "SLICING", "PAUSE", "FINISH", "IDLE", "FAILED", "OFFLINE", "OTHER",
    ];
    for s in states {
        for age in [0, 30, 31, u32::MAX] {
            for f in [0, 1, u32::MAX] {
                let mut v = seed.clone();
                v["state"] = json!(s);
                v["age_s"] = json!(age);
                v["fault"] = json!(f);
                cases.push(v);
            }
        }
    }
    for i in 0..2500 {
        let mut v = seed.clone();
        let n = (i * 7919) % 100000;
        v["state"] = json!(states[i % states.len()]);
        v["layer"] = json!((i * 71) % (n + 1));
        v["layers"] = json!(n);
        v["progress"] = json!(i % 101);
        v["minutes_left"] = json!(n);
        v["bed_c"] = json!(i % 201);
        v["nozzle_c"] = json!(i % 501);
        v["age_s"] = json!(i % 50);
        v["fault"] = json!(if i % 4 == 0 { 1 } else { 0 });
        v["slots"].as_array_mut().unwrap().truncate(i % 5);
        cases.push(v);
    }
    let input = cases.iter().map(|v| format!("{v}\n")).collect::<String>();
    for (v, r) in cases.iter().zip(compare(&panel, &input)) {
        let s = v["state"].as_str().unwrap();
        let stale = v["age_s"].as_u64().unwrap() > 30;
        let active = !stale && states[..7].contains(&s);
        let expected = if stale {
            "STALE"
        } else if s == "OFFLINE" {
            "OFFLINE"
        } else if !active {
            "UNKNOWN"
        } else if v["fault"] != 0 || s == "FAILED" {
            "FAULT"
        } else {
            s
        };
        assert_eq!(r["state"], expected);
        assert_eq!(r["current"], active);
        assert_eq!(r["snapshot"], *v);
        let d = r["display"].as_str().unwrap();
        assert!(d.contains("View only") && d.contains(&format!("● {expected}")));
        if !active {
            assert!(d.contains("Last report") && !d.contains("Nozzle") && !d.contains('%'))
        } else {
            assert!(d.contains(&format!("{}%", v["progress"])) && d.contains("Nozzle"))
        }
    }
    compare(&panel, &examples.replace('\n', "\r\n"));
    let mut bad = vec![
        "".into(),
        "{}".into(),
        "[]".into(),
        "null".into(),
        "broken".into(),
        format!("{seed} null"),
        format!("{}{seed}", " ".repeat(1025)),
        format!(r#"{{"state":"PAUSE",{}"#, &seed.to_string()[1..]),
        "{".into(),
    ];
    for k in seed.as_object().unwrap().keys() {
        let mut v = seed.clone();
        v[k] = Value::Null;
        bad.push(v.to_string());
        v.as_object_mut().unwrap().remove(k);
        bad.push(v.to_string())
    }
    let invalid = json!({"state":["","RUNNING\n","x".repeat(17)],"job":["","a\tb","z\u{1b}[0m","x".repeat(29)," ","text\u{202e}"],
        "progress":[-1,101,true,"45",19.5],"layer":[101],"layers":[0,100000],"minutes_left":[100000],"nozzle_c":[501],"bed_c":[201],
        "fault":[-1,4294967296u64],"age_s":[-1,4294967296u64],"slots":[["a","a","a","a","a"],[""],["\r"],["x".repeat(10)],[1]]});
    for (k, values) in invalid.as_object().unwrap() {
        for value in values.as_array().unwrap() {
            let mut v = seed.clone();
            v[k] = value.clone();
            bad.push(v.to_string())
        }
    }
    bad.push(
        seed.to_string()
            .replace("\"progress\":36", "\"progress\":18446744073709551616"),
    );
    for r in compare(&panel, &(bad.join("\n") + "\n")) {
        assert!(r["state"] == "INVALID" && r["snapshot"].is_null() && r["current"] == false)
    }
    assert!(run(&panel, b"", &["--json"], true).contains("INVALID"));
    let mut extra = seed;
    extra["extra"] = json!("DISCARD_THIS_FIELD");
    assert!(
        !run(&panel, extra.to_string().as_bytes(), &["--json"], true)
            .contains("DISCARD_THIS_FIELD")
    );
    run(&panel, b"", &["--help"], true);
    run(&panel, b"", &["--unknown"], false);
    run(&panel, b"", &["--json", "--color"], false);
    run(&panel, &[255], &["--json"], false);
    run(&panel, &vec![32; 1048577], &["--json"], false);
}
