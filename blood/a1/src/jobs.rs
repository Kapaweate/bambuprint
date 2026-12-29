//! Serialise local operations, protect private files and persist the no-retry
//! decision before the first call that could reach the cloud sender.
use super::*;
use std::io::IsTerminal;
use std::sync::LazyLock;

pub fn messages() -> &'static V {
    static M: LazyLock<V> =
        LazyLock::new(|| serde_json::from_str(include_str!("../messages.json")).unwrap());
    &M
}
fn epoch(root: &Path) -> u64 {
    // A pre-migration approval cannot enable the native implementation.
    let Ok(bytes) = read(&root.join("enabled"), 128, true) else {
        return 0;
    };
    if bytes != b"blood-a1-v2\n" {
        return 0;
    }
    let Ok(m) = root.join("enabled").symlink_metadata() else {
        return 0;
    };
    (m.mtime() as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec() as u64)
}
fn revoke(root: &Path) -> Result<()> {
    for name in ["enabled", "current.json", "review.jpg", "frame.jpg"] {
        remove(&root.join(name))?
    }
    cleanup(root, true)?;
    File::open(root)?.sync_all()?;
    Ok(())
}
fn cleanup(root: &Path, expire: bool) -> Result<usize> {
    let mut plates = 0;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if !valid_id(stem, 32) {
            continue;
        }
        let suffix = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        if !matches!(suffix, "3mf" | "json" | "photo") {
            continue;
        }
        let age = path
            .symlink_metadata()?
            .modified()?
            .elapsed()
            .unwrap_or_default()
            .as_secs();
        if (suffix == "photo" && (expire || age > 75)) || age > 3900 {
            remove(&path)?
        } else if suffix == "3mf" {
            plates += 1
        }
    }
    Ok(plates)
}
fn manifest(root: &Path, sender: &Path) -> Result<V> {
    let data = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".local/share"));
    let plugins = data.join("bambuprint/plugins");
    ensure!(
        plugins.join("libbambu_networking.so").is_file() && sender.metadata()?.mode() & 0o111 != 0,
        "SENDER"
    );
    let mut paths = vec![sender.to_owned(), env::current_exe()?];
    for f in fs::read_dir(plugins)? {
        let p = f?.path();
        if p.file_name()
            .is_some_and(|s| s.to_string_lossy().contains(".so"))
        {
            paths.push(p)
        }
    }
    let mut hashes = json!({});
    for p in paths {
        let mut f = File::open(&p)?;
        let m = f.metadata()?;
        ensure!(
            p.is_absolute()
                && m.is_file()
                && (m.uid() == 0 || m.uid() == unsafe { libc::getuid() })
                && m.mode() & 0o022 == 0,
            "SENDER"
        );
        let mut h = openssl::sha::Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n])
        }
        hashes[p.to_str().context("SENDER")?] = json!(hex(&h.finish()));
    }
    let device = device::config(root)?;
    Ok(
        json!({"sender":sender,"hashes":hashes,"image":studio::image(root)?,"pin":device.public_pin,"unit":device.unit}),
    )
}
fn verified(root: &Path) -> Result<PathBuf> {
    let m = load(&root.join("tools.json"))?;
    let sender = Path::new(string(&m["sender"])?);
    ensure!(manifest(root, sender)? == m, "SENDER");
    Ok(sender.to_owned())
}
fn configure(root: &Path, args: &[String]) -> Result<V> {
    if args == ["disable"] {
        revoke(root)?;
        return Ok(
            json!({"state":"DISABLED","message":"Future starts disabled. Check previous submissions on the printer."}),
        );
    }
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "LOCKED"
    );
    match (args[0].as_str(), args.len()) {
        ("setup", 1) => {
            revoke(root)?;
            device::setup(root)?;
        }
        ("slicer", 2)
            if args[1]
                .strip_prefix("sha256:")
                .is_some_and(|h| valid_id(h, 64)) =>
        {
            revoke(root)?;
            write(&root.join("studio-image"), args[1].as_bytes())?;
        }
        ("enable", 2) if Path::new(&args[1]).is_absolute() => {
            let m = manifest(root, &fs::canonicalize(&args[1])?)?;
            ensure!(!root.join("unresolved.json").try_exists()?, "UNKNOWN_SEND");
            eprintln!(
                "This allows physical submissions through Bambu Cloud. Type ENABLE to proceed."
            );
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            ensure!(answer.trim_end() == "ENABLE", "LOCKED");
            revoke(root)?;
            save(&root.join("tools.json"), &m)?;
            write(&root.join("enabled"), b"blood-a1-v2\n")?;
            ensure!(epoch(root) > 0, "LOCKED");
            return Ok(json!({"state":"ENABLED","message":"Prepare a new plan for review."}));
        }
        _ => bail!("INVALID"),
    }
    Ok(json!({"state":"CONFIGURED","message":"Saved locally. Submissions disabled."}))
}
fn event(root: &Path, r: &str, state: &str, job: &V) -> Result<()> {
    let mut f = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join("results.log"))?;
    writeln!(
        f,
        "{}",
        json!({"at":device::utc(now()),"ref":r,"state":state,"sha256":job["sha256"],"name":job["name"]})
    )?;
    f.sync_all()?;
    Ok(())
}
pub struct Local;
pub trait Hardware {
    fn slice(&self, root: &Path, args: &[String]) -> Result<(V, Vec<u8>)>;
    fn observe(&self, root: &Path, job: &V) -> Result<(V, String)>;
    fn photo(&self, root: &Path) -> Result<Vec<u8>>;
    fn validate(&self, root: &Path, job: &V, bytes: &[u8]) -> Result<()>;
    fn send(
        &self,
        root: &Path,
        r: &str,
        body: &[u8],
        job: &V,
        mapping: &V,
        receipt: &V,
    ) -> Result<bool>;
}
fn colors(job: &V) -> Result<Vec<String>> {
    job["filaments"]
        .as_array()
        .context("PLATE")?
        .iter()
        .map(|f| {
            Ok(string(&f["rgb"])?
                .strip_prefix('#')
                .context("COLORS")?
                .to_owned())
        })
        .collect()
}
fn mapping_arg(mapping: &V) -> Result<String> {
    let a = mapping.as_array().context("AMS")?;
    ensure!((1..=4).contains(&a.len()), "AMS");
    let mut specs = vec![];
    let mut used = std::collections::BTreeSet::new();
    for (i, pair) in a.iter().enumerate() {
        let slot = number(&pair[1])?;
        ensure!(
            pair[0] == i + 1 && (1..=4).contains(&slot) && used.insert(slot),
            "AMS"
        );
        specs.push(format!("{}:{}", i + 1, slot - 1));
    }
    Ok(specs.join(","))
}
impl Hardware for Local {
    fn slice(&self, root: &Path, args: &[String]) -> Result<(V, Vec<u8>)> {
        studio::slice(root, args)
    }
    fn observe(&self, root: &Path, job: &V) -> Result<(V, String)> {
        let d = device::config(root).context("SETUP_REQUIRED")?;
        let p = device::report(root).context("NO_STATUS")?;
        let out = engine(
            "preflight",
            &serde_json::to_vec(&json!({"report":p,"colors":colors(job)?}))?,
        )?;
        if let Ok(reason) = std::str::from_utf8(&out)
            && messages().get(reason).is_some()
        {
            bail!("{reason}")
        }
        let mapping: V = serde_json::from_slice(&out)?;
        mapping_arg(&mapping)?;
        ensure!(
            mapping.as_array().unwrap().len() == colors(job)?.len(),
            "AMS"
        );
        let state = json!([
            d.public_pin,
            d.unit,
            p["gcode_state"],
            p["task_id"],
            p["subtask_id"],
            p["subtask_name"],
            p["gcode_file"],
            p["start_time"],
            p["total_layer_num"]
        ]);
        Ok((mapping, digest(&serde_json::to_vec(&state)?)))
    }
    fn photo(&self, root: &Path) -> Result<Vec<u8>> {
        device::photo(root)
    }
    fn validate(&self, root: &Path, job: &V, bytes: &[u8]) -> Result<()> {
        let result = archive::inspect(bytes, string(&job["name"])?, &job["mm"], &colors(job)?)?;
        ensure!(result == *job, "MISMATCH");
        verified(root).context("SENDER")?;
        Ok(())
    }
    fn send(
        &self,
        root: &Path,
        r: &str,
        body: &[u8],
        job: &V,
        mapping: &V,
        receipt: &V,
    ) -> Result<bool> {
        let dir = tempfile::Builder::new().prefix("send-").tempdir_in(root)?;
        let path = dir.path().join(format!("plate_{}.gcode.3mf", &r[..10]));
        write(&path, body)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400))?;
        ensure!(
            digest(&read(&path, 32 * MIB, true)?) == job["sha256"],
            "MISMATCH"
        );
        let sender = verified(root)?;
        let mut cmd = Command::new(sender);
        for (k, _) in env::vars_os() {
            if k.to_string_lossy().starts_with("BAMBUPRINT_") {
                cmd.env_remove(k);
            }
        }
        let log = dir.path().join("response");
        cmd.env("BAMBUPRINT_PRINTER", device::config(root)?.unit)
            .args([
                "print",
                "--require-exact-device",
                "--ams",
                &mapping_arg(mapping)?,
            ])
            .arg(path)
            .stdout(File::create(&log)?);
        ensure!(fresh(root, receipt)?, "LOCKED");
        timed(&mut cmd, 180)?;
        Ok(std::str::from_utf8(&read(&log, MIB, true)?)?
            .lines()
            .any(|s| s.trim().starts_with("Print started on ")))
    }
}
fn fresh(root: &Path, receipt: &V) -> Result<bool> {
    let e = epoch(root);
    let t = number(&receipt["captured"])?
        .checked_mul(1000)
        .context("EXPIRED")?;
    Ok(e > 0 && receipt["generation"] == e && ms().checked_sub(t).is_some_and(|age| age <= 45000))
}
fn policy(g: &V) -> Result<()> {
    let reply = String::from_utf8(engine("gate", &serde_json::to_vec(g)?)?)?;
    ensure!(reply == "OK", "{reply}");
    Ok(())
}
fn status(state: &str, r: &str) -> V {
    let message = match state {
        "ACCEPTED" => "Sender accepted. Check the printer. Never retry.",
        "ATTEMPTED" | "UNCERTAIN" => "Verify at the printer. Do not repeat this submission.",
        "READY_FOR_REVIEW" => "Review this exact plan within one hour. No print sent.",
        "REVIEW_IMAGE" => "Inspect the full photo now. Stop if the bed is occupied or unclear.",
        _ => "No submission.",
    };
    json!({"state":state,"ref":r,"message":message})
}
pub fn run(root: &Path, args: &[String], hw: &impl Hardware) -> Result<V> {
    let mut v = operate(root, args, hw)?;
    v["chat_start_enabled"] = json!(epoch(root) > 0);
    v["owner_approval_required"] = json!(true);
    Ok(v)
}
fn operate(root: &Path, args: &[String], hw: &impl Hardware) -> Result<V> {
    let start = ms();
    let op = args.first().context("INVALID")?.as_str();
    let pending = root.join("unresolved.json");
    let permission = epoch(root);
    let unresolved = pending.try_exists()?;
    if matches!(op, "setup" | "slicer" | "enable" | "disable") {
        return configure(root, args);
    }
    if args == ["capabilities"] {
        return Ok(
            json!({"state":"CAPABILITIES","camera_configured":device::config(root).is_ok(),
            "unresolved":unresolved,"limits":{"minutes":480,"grams":250,"attempts_per_24h":4,"review_seconds":45},
            "message":if unresolved{"Previous attempt unresolved. Do not retry."}else if permission>0{"Explicit approval and fresh review required."}else{"Preparation and review only. Starts disabled."}}),
        );
    }
    if op == "plan" || args == ["demo"] {
        let stat = fs::File::open(root)?;
        use std::os::fd::AsRawFd;
        let mut space = unsafe { std::mem::zeroed::<libc::statvfs>() };
        ensure!(
            unsafe { libc::fstatvfs(stat.as_raw_fd(), &mut space) } == 0
                && (space.f_bavail as u128) * (space.f_frsize as u128) >= 700 * MIB as u128
                && cleanup(root, false)? < 8,
            "CAPACITY"
        );
        let (job, body) = hw.slice(root, args)?;
        if op == "demo" {
            return Ok(
                json!({"state":"DEMO_ONLY","job":job,"message":"Offline sample. No pending job."}),
            );
        }
        cleanup(root, true)?;
        let r = id();
        write(&root.join(format!("{r}.3mf")), &body)?;
        save(
            &root.join(format!("{r}.json")),
            &json!({"job":job,"generation":permission,"created":now()}),
        )?;
        event(root, &r, "PREPARED", &job)?;
        let mut out = status("READY_FOR_REVIEW", &r);
        out["job"] = job;
        return Ok(out);
    }
    let confirm = op == "confirm";
    if confirm {
        ensure!(
            args.len() == 5
                && valid_id(&args[2], 32)
                && args[3..] == ["--owner-approved", "--bed-clear"],
            "APPROVAL"
        );
    } else {
        ensure!(
            args.len() == 2 && matches!(op, "review" | "discard" | "result"),
            "INVALID"
        )
    }
    let r = &args[1];
    ensure!(valid_id(r, 32), "INVALID");
    let file = |suffix: &str| root.join(format!("{r}.{suffix}"));
    let (ticket, plate, review, spent) = (file("json"), file("3mf"), file("photo"), file("spent"));
    if spent.try_exists()? {
        ensure!(op == "result", "CONSUMED");
        return Ok(status(string(&load(&spent)?["state"])?, r));
    }
    if unresolved && load(&pending)?["ref"] == *r {
        ensure!(op == "result", "UNKNOWN_SEND");
        return Ok(status("UNCERTAIN", r));
    }
    let saved = load(&ticket).context("EXPIRED")?;
    let job = &saved["job"];
    if op == "discard" {
        save(&spent, &json!({"state":"DISCARDED"}))?;
        event(root, r, "DISCARDED", job)?;
        for file in [ticket, plate, review] {
            remove(&file)?
        }
        return Ok(status("DISCARDED", r));
    }
    let age = now()
        .checked_sub(number(&saved["created"])?)
        .context("EXPIRED")?;
    ensure!(age < 3600, "EXPIRED");
    let body = read(&plate, 32 * MIB, true)?;
    ensure!(digest(&body) == job["sha256"], "MISMATCH");
    if op == "result" {
        let mut out = status("READY_FOR_REVIEW", r);
        out["job"] = job.clone();
        return Ok(out);
    }
    let history = root.join("attempts.json");
    let mut attempts = if history.try_exists()? {
        load(&history)?
    } else {
        json!([])
    };
    let mut gate = json!({"created":saved["created"],"now_ms":ms(),"epoch":saved["generation"],"permission":permission,
        "minutes":job["minutes"],"grams":job["grams"],"unresolved":unresolved,"attempts":attempts,"confirm":false,
        "owner_approved":false,"bed_clear":false,"captured":0,"frame":"","attempted":false,"matching":false,"requested_ms":start});
    policy(&gate)?;
    let picture = root.join("review.jpg");
    let current = root.join("current.json");
    if !confirm {
        cleanup(root, true)?;
        remove(&picture)?;
        remove(&current)?;
        let (mapping, state) = hw.observe(root, job)?;
        let captured = now();
        let photo = hw.photo(root).context("CAMERA")?;
        check("frame", &photo).context("CAMERA")?;
        ensure!(
            (captured * 1000..=captured * 1000 + 15000).contains(&ms()),
            "CAMERA"
        );
        let frame = digest(&photo);
        gate["frame"] = json!(frame);
        gate["captured"] = json!(captured);
        gate["now_ms"] = json!(ms());
        policy(&gate)?;
        let mut out = status("REVIEW_IMAGE", r);
        write(&picture, &photo)?;
        if permission != 0 {
            let review_id = id();
            let receipt = json!({"ref":r,"review_id":review_id,"generation":permission,"plate":job["sha256"],
                "frame":frame,"captured":captured,"state":state,"mapping":mapping,"job_digest":digest(&serde_json::to_vec(job)?)});
            save(&review, &receipt)?;
            save(&current, &receipt)?;
            out["review_id"] = json!(review_id);
        }
        out["can_request_start"] = json!(permission != 0);
        out["job"] = job.clone();
        out["image"] = json!(picture);
        out["mapping"] = mapping;
        out["captured"] = json!(captured);
        out["expires_at"] = json!(captured + 45);
        return Ok(out);
    }
    ensure!(permission != 0, "LOCKED");
    let receipt = load(&review).context("EXPIRED")?;
    ensure!(
        receipt == load(&current)?
            && receipt["ref"] == *r
            && receipt["review_id"] == args[2]
            && receipt["plate"] == job["sha256"]
            && receipt["job_digest"] == digest(&serde_json::to_vec(job)?)
            && receipt["frame"] == digest(&read(&picture, 393216, true)?)
            && fresh(root, &receipt)?,
        "MISMATCH"
    );
    gate["confirm"] = json!(true);
    gate["owner_approved"] = json!(args[3] == "--owner-approved");
    gate["bed_clear"] = json!(args[4] == "--bed-clear");
    gate["captured"] = receipt["captured"].clone();
    gate["frame"] = receipt["frame"].clone();
    gate["matching"] = json!(true);
    gate["now_ms"] = json!(ms());
    policy(&gate)?;
    remove(&review)?;
    remove(&current)?;
    remove(&picture)?;
    hw.validate(root, job, &body)?;
    let (mapping, state) = hw.observe(root, job)?;
    gate["matching"] = json!(mapping == receipt["mapping"] && state == receipt["state"]);
    gate["now_ms"] = json!(ms());
    gate["permission"] = json!(epoch(root));
    policy(&gate)?;
    ensure!(fresh(root, &receipt)? && !pending.try_exists()?, "LOCKED");
    let ts = now();
    let list = attempts.as_array_mut().context("LOCKED")?;
    list.retain(|a| {
        a["ts"]
            .as_u64()
            .is_none_or(|v| ts.saturating_sub(v) < 86400)
    });
    list.push(json!({"ts":ts,"ref":r,"frame":receipt["frame"]}));
    save(&pending, &json!({"ts":ts,"ref":r,"plate":job["sha256"]}))?;
    save(&spent, &json!({"state":"ATTEMPTED"}))?;
    save(&history, &attempts)?;
    event(root, r, "ATTEMPTED", job)?;
    let accepted = fresh(root, &receipt)?
        && hw
            .send(root, r, &body, job, &mapping, &receipt)
            .unwrap_or(false);
    let outcome = if accepted { "ACCEPTED" } else { "UNCERTAIN" };
    save(&spent, &json!({"state":outcome}))?;
    event(root, r, outcome, job)?;
    if accepted {
        remove(&pending)?;
    }
    remove(&ticket)?;
    remove(&plate)?;
    Ok(status(outcome, r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    #[derive(Default)]
    struct Fake {
        calls: Cell<u32>,
        mode: Cell<&'static str>,
    }
    fn frame() -> Vec<u8> {
        let mut b = vec![255, 216, 255, 192, 0, 17, 8, 4, 56, 6, 0, 3];
        b.resize(21, 0);
        b.extend([255, 218, 0, 2]);
        b.resize(36000, 1);
        b.extend([255, 217]);
        b
    }
    impl Hardware for Fake {
        fn slice(&self, _: &Path, _: &[String]) -> Result<(V, Vec<u8>)> {
            let b = b"synthetic".to_vec();
            Ok((
                json!({"sha256":digest(&b),"minutes":7,"grams":5.0,"name":"example"}),
                b,
            ))
        }
        fn photo(&self, _: &Path) -> Result<Vec<u8>> {
            Ok(if self.mode.get() == "dark" {
                vec![0; 40000]
            } else {
                frame()
            })
        }
        fn observe(&self, root: &Path, _: &V) -> Result<(V, String)> {
            match self.mode.get() {
                "off" => revoke(root)?,
                "busy" => bail!("BUSY"),
                "ams" => return Ok((json!([[1, 4]]), "fixed".into())),
                "state" => return Ok((json!([[1, 1]]), "different".into())),
                _ => (),
            }
            Ok((json!([[1, 1]]), "fixed".into()))
        }
        fn validate(&self, _: &Path, _: &V, _: &[u8]) -> Result<()> {
            ensure!(self.mode.get() != "tamper", "SENDER");
            Ok(())
        }
        fn send(&self, root: &Path, r: &str, _: &[u8], _: &V, _: &V, _: &V) -> Result<bool> {
            assert_eq!(load(&root.join("unresolved.json"))?["ref"], r);
            assert_eq!(
                load(&root.join(format!("{r}.spent")))?["state"],
                "ATTEMPTED"
            );
            self.calls.set(self.calls.get() + 1);
            if self.mode.get() == "lost" {
                bail!("timeout")
            }
            Ok(true)
        }
    }
    struct Lab {
        dir: tempfile::TempDir,
        hw: Fake,
    }
    impl Lab {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let hw = Fake::default();
            Self { dir, hw }
        }
        fn call(&self, args: &[&str]) -> Result<V> {
            run(
                self.dir.path(),
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                &self.hw,
            )
        }
        fn enable(&self) {
            write(&self.dir.path().join("enabled"), b"blood-a1-v2\n").unwrap()
        }
        fn plan(&self) -> String {
            self.call(&["plan", "cube", "white", "cube.stl"]).unwrap()["ref"]
                .as_str()
                .unwrap()
                .into()
        }
        fn reviewed(&self) -> (String, String) {
            self.enable();
            let r = self.plan();
            let v = self.call(&["review", &r]).unwrap();
            (r, v["review_id"].as_str().unwrap().into())
        }
        fn confirm(&self, r: &str, t: &str) -> Result<V> {
            self.call(&["confirm", r, t, "--owner-approved", "--bed-clear"])
        }
    }
    #[test]
    fn simulated_send_once() {
        let l = Lab::new();
        let (r, t) = l.reviewed();
        assert_eq!(l.confirm(&r, &t).unwrap()["state"], "ACCEPTED");
        assert!(l.confirm(&r, &t).is_err());
        assert_eq!(l.call(&["result", &r]).unwrap()["state"], "ACCEPTED");
        assert_eq!(l.hw.calls.get(), 1);
    }
    #[test]
    fn ambiguous_send() {
        let l = Lab::new();
        let (r, t) = l.reviewed();
        l.hw.mode.set("lost");
        assert_eq!(l.confirm(&r, &t).unwrap()["state"], "UNCERTAIN");
        assert!(l.confirm(&r, &t).is_err());
        assert!(l.call(&["review", &l.plan()]).is_err());
        assert_eq!(l.hw.calls.get(), 1);
    }
    #[test]
    fn reject_changes_after_review() {
        for mode in ["busy", "ams", "state", "tamper", "off"] {
            let l = Lab::new();
            let (r, t) = l.reviewed();
            l.hw.mode.set(mode);
            assert!(l.confirm(&r, &t).is_err(), "{mode}");
            l.hw.mode.set("");
            assert!(l.confirm(&r, &t).is_err());
            assert_eq!(l.hw.calls.get(), 0);
        }
    }
    #[test]
    fn owner_and_bed_both_required() {
        let l = Lab::new();
        let (r, t) = l.reviewed();
        for args in [
            vec!["confirm", &r, &t],
            vec!["confirm", &r, &t, "--bed-clear"],
            vec!["confirm", &r, &t, "--owner-approved"],
            vec!["confirm", &r, &t, "--owner-approved", "--force"],
        ] {
            assert!(l.call(&args).is_err())
        }
        assert!(l.confirm(&r, &id()).is_err());
        assert!(l.confirm(&id(), &t).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn crossed_reviews() {
        let l = Lab::new();
        let (r, t) = l.reviewed();
        l.call(&["review", &r]).unwrap();
        assert!(l.confirm(&r, &t).is_err());
        let r2 = l.plan();
        l.call(&["review", &r2]).unwrap();
        assert!(l.confirm(&r, &t).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn interrupted() {
        let l = Lab::new();
        let (r, t) = l.reviewed();
        save(&l.dir.path().join("unresolved.json"), &json!({"ref":r})).unwrap();
        assert!(l.confirm(&r, &t).is_err());
        assert!(l.call(&["discard", &r]).is_err());
        assert_eq!(l.call(&["result", &r]).unwrap()["state"], "UNCERTAIN");
        assert_eq!(l.hw.calls.get(), 0);
    }
    #[test]
    fn revoke_old_jobs() {
        let l = Lab::new();
        let r = l.plan();
        let v = l.call(&["review", &r]).unwrap();
        assert_eq!(v["can_request_start"], false);
        assert!(v.get("review_id").is_none());
        l.enable();
        assert!(l.call(&["review", &r]).is_err());
        let (r, t) = l.reviewed();
        l.call(&["disable"]).unwrap();
        assert!(l.confirm(&r, &t).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn replace_evidence() {
        for suffix in ["review.jpg", "current.json", "3mf", "photo", "json"] {
            let l = Lab::new();
            let (r, t) = l.reviewed();
            let file = if suffix.contains('.') {
                suffix.into()
            } else {
                format!("{r}.{suffix}")
            };
            write(&l.dir.path().join(file), b"changed").unwrap();
            assert!(l.confirm(&r, &t).is_err());
            assert_eq!(l.hw.calls.get(), 0)
        }
    }
    #[test]
    fn malformed_picture() {
        let l = Lab::new();
        let r = l.plan();
        l.hw.mode.set("dark");
        assert!(l.call(&["review", &r]).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn withdraw_and_demo() {
        let l = Lab::new();
        assert_eq!(l.call(&["demo"]).unwrap()["state"], "DEMO_ONLY");
        assert_eq!(l.dir.path().read_dir().unwrap().count(), 0);
        let r = l.plan();
        assert_eq!(l.call(&["discard", &r]).unwrap()["state"], "DISCARDED");
        assert!(l.call(&["review", &r]).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn no_direct_commands() {
        let l = Lab::new();
        for name in [
            "start", "approve", "print", "pause", "stop", "send", "resume", "retry", "upload",
            "--force", "unblock",
        ] {
            assert!(l.call(&[name]).is_err())
        }
        assert!(l.call(&["discard", "../invalid"]).is_err());
        assert_eq!(l.hw.calls.get(), 0)
    }
    #[test]
    fn history_limits() {
        let frame = digest(b"test");
        let g = json!({"created":99999,"now_ms":100000000,"epoch":1,"permission":1,"minutes":480,"grams":250,
        "unresolved":false,"attempts":[],"confirm":true,"owner_approved":true,"bed_clear":true,
        "captured":99955,"frame":frame,"attempted":false,"matching":true,"requested_ms":99999000});
        policy(&g).unwrap();
        for (key, val) in [
            ("now_ms", json!(100000001)),
            ("minutes", json!(481)),
            ("grams", json!(250.01)),
            ("grams", json!(0)),
            ("created", json!(96400)),
            ("permission", json!(0)),
            ("matching", json!(false)),
            ("owner_approved", json!(false)),
            ("bed_clear", json!(false)),
            ("requested_ms", json!(99987999)),
            ("attempted", json!(true)),
            ("attempts", json!([{"ts":99000,"frame":frame}])),
            ("attempts", json!([{"ts":99820,"frame":digest(b"a")}])),
            ("attempts", json!([{"ts":100001,"frame":digest(b"a")}])),
            (
                "attempts",
                json!(
                    (1..5)
                        .map(|i| json!({"ts":100000-i*1000,"frame":digest(&[i as u8])}))
                        .collect::<Vec<_>>()
                ),
            ),
        ] {
            let mut changed = g.clone();
            changed[key] = val;
            assert!(policy(&changed).is_err(), "{key}");
        }
    }
    #[test]
    fn check_mapping() {
        assert_eq!(mapping_arg(&json!([[1, 3], [2, 1]])).unwrap(), "1:2,2:0");
        for m in [json!([]), json!([[1, 5]]), json!([[1, 2], [2, 2]])] {
            assert!(mapping_arg(&m).is_err())
        }
    }
}
