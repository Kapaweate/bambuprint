//! Local OS and format adapters for the Blood panel. All validation failures stop the operation.
use anyhow::{Context, Result, bail, ensure};
use openssl::sha::sha256;
use serde_json::{Value as V, json};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wait_timeout::ChildExt;
mod archive;
#[cfg(test)]
mod bench;
mod device;
mod jobs;
mod studio;

const MIB: usize = 1024 * 1024;
fn ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn now() -> u64 {
    ms() / 1000
}
fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn digest(data: &[u8]) -> String {
    hex(&sha256(data))
}
fn valid_id(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn string(v: &V) -> Result<&str> {
    v.as_str().context("INVALID")
}
fn number(v: &V) -> Result<u64> {
    v.as_u64().context("INVALID")
}
#[path = "../../bridge.rs"]
mod bridge;
use bridge::{engine, evaluate};
fn check(op: &str, b: &[u8]) -> Result<()> {
    ensure!(engine(op, b)? == b"OK", "POLICY");
    Ok(())
}
fn timed(cmd: &mut Command, secs: u64) -> Result<()> {
    let mut c = cmd.stdin(Stdio::null()).stderr(Stdio::null()).spawn()?;
    match c.wait_timeout(Duration::from_secs(secs))? {
        Some(s) => ensure!(s.success(), "UNAVAILABLE"),
        None => {
            let _ = c.kill();
            let _ = c.wait();
            bail!("UNAVAILABLE")
        }
    }
    Ok(())
}

fn read(p: &Path, limit: usize, private: bool) -> Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.len() > 0 && m.len() <= limit as u64,
        "INVALID"
    );
    if private {
        ensure!(
            m.uid() == unsafe { libc::getuid() } && m.mode() & 0o077 == 0,
            "LOCKED"
        )
    }
    let mut bytes = Vec::with_capacity(m.len() as usize);
    f.take(m.len() + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == m.len(), "MISMATCH");
    Ok(bytes)
}
fn write(p: &Path, b: &[u8]) -> Result<()> {
    let dir = p.parent().context("INVALID")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(b)?;
    tmp.as_file().sync_all()?;
    tmp.persist(p)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
fn remove(p: &Path) -> Result<()> {
    match fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
fn save(p: &Path, v: &V) -> Result<()> {
    write(p, &serde_json::to_vec(v)?)
}
fn load(p: &Path) -> Result<V> {
    Ok(serde_json::from_slice(&read(p, 16384, true)?)?)
}
fn home() -> Result<PathBuf> {
    let p = PathBuf::from(env::var_os("HOME").context("LOCKED")?);
    ensure!(p.is_absolute(), "LOCKED");
    Ok(p)
}
fn lock(root: &Path) -> Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let meta = root.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o077 == 0,
        "LOCKED"
    );
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("lock"))?;
    file.try_lock().context("BUSY_WORKER")?;
    Ok(file)
}
fn observe(root: &Path, op: &str, js: bool) -> Result<V> {
    let mut v = json!({"can_start":false,"plate_clear":null});
    if op != "camera" {
        let start = now();
        match device::report(root).and_then(|p| device::project(&p, start)) {
            Ok(view) => {
                if !js {
                    println!("{}", string(&view["display"])?)
                }
                v["status"] = view["status"].clone();
            }
            Err(_) => v["status"] = json!({"state":"UNAVAILABLE","current":false}),
        }
    }
    if op != "status" {
        let path = root.join("frame.jpg");
        remove(&path)?;
        let start = now();
        v["camera"] = match device::photo(root).and_then(|b| {
            ensure!(
                (start * 1000..=start * 1000 + 15000).contains(&ms()),
                "CAMERA"
            );
            write(&path, &b)
        }) {
            Ok(()) => json!({"captured":start,"current":true,"path":path}),
            Err(_) => json!({"current":false,"state":"UNAVAILABLE"}),
        };
    }
    Ok(v)
}
fn run(args: &[String], js: bool) -> Result<V> {
    let root = home()?.join(".local/share/bambuprint-panel");
    let _lock = lock(&root)?;
    if args.len() == 1 && matches!(args[0].as_str(), "check" | "camera" | "status") {
        return observe(&root, &args[0], js);
    }
    jobs::run(&root, args, &jobs::Local)
}
fn main() {
    unsafe {
        libc::umask(0o077);
        if libc::setrlimit(
            libc::RLIMIT_CORE,
            &libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            },
        ) != 0
        {
            eprintln!("Cannot disable core dumps");
            std::process::exit(1)
        }
    }
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h") {
        println!("{}", include_str!("../usage.txt"));
        return;
    }
    let js = args.last().is_some_and(|s| s == "--json");
    if js {
        args.pop();
    }
    if args.len() == 2 && args[0] == "__studio" {
        if studio::worker(&args[1]).is_err() {
            std::process::exit(1)
        }
        return;
    }
    let mut exit_code = 1;
    let mut ok = true;
    let mut result = match run(&args, js) {
        Ok(v) => v,
        Err(e) => {
            ok = false;
            let msg = e.to_string();
            let reason = if jobs::messages().get(&msg).is_some() {
                &msg
            } else {
                "UNAVAILABLE"
            };
            let state = match reason {
                "INVALID" | "BAD_INPUT" | "APPROVAL" => {
                    exit_code = 2;
                    "INVALID"
                }
                "UNAVAILABLE" | "BUSY_WORKER" => "UNAVAILABLE",
                _ => "BLOCKED",
            };
            let mut message = jobs::messages()[reason]
                .as_str()
                .unwrap_or("Request unavailable.")
                .to_owned();
            if args.first().is_some_and(|s| s == "confirm") {
                message.push_str(
                    " Verify the result and printer before proceeding. Never repeat a submission.",
                );
            }
            json!({"state":state,"reason":reason,"message":message,"owner_approval_required":true})
        }
    };
    if matches!(
        result["state"].as_str(),
        Some("ATTEMPTED" | "UNCERTAIN" | "BLOCKED")
    ) || ["status", "camera"]
        .iter()
        .any(|k| result[*k]["current"] == false)
    {
        ok = false
    }
    result["can_start"] = json!(false);
    result["plate_clear"] = V::Null;
    if js {
        println!("{result}")
    } else {
        if let Some(s) = result["state"].as_str() {
            println!("A1   ·   {s}")
        }
        if let Some(m) = result["message"].as_str() {
            println!("{m}")
        }
        for field in [
            "job",
            "mapping",
            "ref",
            "image",
            "review_id",
            "camera",
            "limits",
            "chat_start_enabled",
            "unresolved",
            "camera_configured",
        ] {
            if let Some(v) = result.get(field) {
                println!("{field}  {v}")
            }
        }
        if result["status"]["current"] == false {
            println!("No current status.")
        }
    }
    if !ok {
        std::process::exit(exit_code)
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    #[test]
    fn private_single_writer_and_no_links() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let root = parent.path().join("private");
        let _writer = lock(&root)?;
        assert!(lock(&root).is_err());
        let file = root.join("sample");
        write(&file, b"fixture")?;
        assert_eq!(read(&file, 7, true)?, b"fixture");
        assert!(read(&file, 6, true).is_err());
        let link = root.join("link");
        std::os::unix::fs::symlink(&file, &link)?;
        assert!(read(&link, 7, true).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        assert!(read(&file, 7, true).is_err());
        Ok(())
    }

    #[test]
    fn malformed_abi_requests_fail_closed() {
        for op in [
            "bogus",
            "live",
            "profile",
            "gate",
            "mesh",
            "dimensions",
            "frame",
            "recipe",
            "plate",
            "multi",
        ] {
            assert!(engine(op, b"invalid").is_err(), "{op}");
        }
        assert!(check("frame", &vec![0; 393217]).is_err());
        assert!(check("frame", b"\xff\xd8\xff\xd9").is_err());
    }
}
