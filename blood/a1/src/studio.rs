//! Offline Studio invocation. The Blood recipe supplies the fixed printer,
//! material, nozzle map, purge matrix and assembly transform.
use super::*;
use archive::{MODEL, PROFILE, SETTINGS, unique};
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Recipe {
    machine: String,
    process: String,
    filament: String,
    bed: String,
    colors: Vec<String>,
    ids: Vec<String>,
    nozzle_map: Vec<String>,
    purge: Vec<String>,
    transform: String,
}
pub fn image(root: &Path) -> Result<String> {
    let s = String::from_utf8(read(&root.join("studio-image"), 71, true)?)?;
    ensure!(
        s.strip_prefix("sha256:").is_some_and(|h| valid_id(h, 64)),
        "PROGRAM"
    );
    Ok(s)
}
fn container(folder: &Path, image: &str, colors: &[String]) -> Result<Command> {
    let path = folder.to_str().context("PROGRAM")?;
    ensure!(!path.contains([',', '"']), "PROGRAM");
    let user = format!("{}:{}", unsafe { libc::getuid() }, unsafe {
        libc::getgid()
    });
    let mut c = Command::new("docker");
    c.args([
        "--context",
        "default",
        "run",
        "--pull=never",
        "--rm",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--user",
        &user,
        "--pids-limit=256",
        "--cpus=1.5",
        "--memory=1536m",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,size=512m,mode=1777",
        "--env",
        "HOME=/tmp",
        "--mount",
        &format!("type=bind,source={path},target=/job"),
        "--workdir",
        "/job",
        "--entrypoint",
        "/usr/bin/timeout",
        image,
        "-k",
        "10s",
        "600s",
        "xvfb-run",
        "-a",
        "/job/worker",
        "__studio",
        &colors.join(","),
    ]);
    Ok(c)
}
pub fn slice(root: &Path, args: &[String]) -> Result<(V, Vec<u8>)> {
    let demo = args == ["demo"];
    let (name, colors) = if demo {
        ("test-cube", vec!["FFFFFF".to_string()])
    } else {
        let colors: Vec<String> = serde_json::from_value(evaluate("plan", &json!(args))?)?;
        ensure!(
            !colors.is_empty() && colors.len() <= 4 && args.len() == 2 + 2 * colors.len(),
            "BAD_INPUT"
        );
        (args[1].as_str(), colors)
    };

    let folder = tempfile::Builder::new().prefix("work-").tempdir_in(root)?;
    let path = folder.path();
    let mut parts = vec![];
    for i in 0..colors.len() {
        let raw = if demo {
            block()
        } else {
            read(Path::new(&args[3 + 2 * i]), 12 * MIB, false).context("BAD_INPUT")?
        };
        let data = engine("mesh", &raw).context("BAD_INPUT")?;
        ensure!(parts.len() + data.len() <= 12 * MIB, "BAD_INPUT");
        write(&path.join(format!("part{i}.stl")), &data)?;
        parts.extend(data);
    }
    let dims: V = serde_json::from_slice(&engine("dimensions", &parts).context("BAD_INPUT")?)?;
    ensure!(dims.as_array().is_some_and(|d| d.len() == 3), "BAD_INPUT");
    let img = image(root).context("PROGRAM")?;
    ensure!(unsafe { libc::getuid() } != 0, "PROGRAM");
    fs::copy(env::current_exe()?, path.join("worker"))?;
    fs::set_permissions(path.join("worker"), fs::Permissions::from_mode(0o500))?;
    timed(container(path, &img, &colors)?.stdout(Stdio::null()), 650).context("SLICER")?;
    ensure!(
        !path.join("sliced").symlink_metadata()?.is_symlink(),
        "PLATE"
    );
    archive::prepare(
        &read(&path.join("sliced/job.3mf"), 120 * MIB, false)?,
        name,
        &dims,
        &colors,
    )
}
fn block() -> Vec<u8> {
    let mut b = vec![0; 80];
    b.extend(12u32.to_le_bytes());
    for [a, c, d, e] in [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ] {
        for tri in [[a, c, d], [a, d, e]] {
            b.extend([0; 12]);
            for v in tri {
                for (mask, size) in [(1, 16f32), (2, 16.), (4, 5.)] {
                    b.extend((if v & mask == 0 { 0.0 } else { size }).to_le_bytes());
                }
            }
            b.extend([0; 2]);
        }
    }
    b
}
fn index(dir: &Path, files: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let f = entry?;
        if f.file_type()?.is_dir() {
            index(&f.path(), files)?
        } else if f.path().extension().is_some_and(|e| e == "json") {
            let key = f.path().file_stem().unwrap().to_string_lossy().into_owned();
            let p = f.path();
            files.entry(key).or_insert(p);
        }
    }
    Ok(())
}
fn flat(files: &BTreeMap<String, PathBuf>, name: &str, depth: usize) -> Result<V> {
    ensure!(depth < 24, "SLICER");
    let mut v: V = serde_json::from_slice(&fs::read(files.get(name).context("SLICER")?)?)?;
    if let Some(parent) = v["inherits"].as_str().filter(|p| !p.is_empty()) {
        let mut base = flat(files, parent, depth + 1)?;
        base.as_object_mut()
            .context("SLICER")?
            .extend(v.as_object().context("SLICER")?.clone());
        v = base;
    }
    let obj = v.as_object_mut().context("SLICER")?;
    obj.remove("inherits");
    if let Some(V::Array(includes)) = obj.remove("include") {
        for inc in includes {
            let template: V =
                serde_json::from_slice(&fs::read(files.get(string(&inc)?).context("SLICER")?)?)?;
            for (key, val) in template.as_object().context("SLICER")? {
                if !matches!(key.as_str(), "name" | "instantiation" | "type" | "from") {
                    obj.insert(key.clone(), val.clone());
                }
            }
        }
    }
    Ok(v)
}
fn presets(dir: &Path, out: &Path, r: &Recipe) -> Result<(String, String)> {
    let mut sets = vec![];
    let mut fils = vec![];
    for (kind, name) in [
        ("machine", &r.machine),
        ("process", &r.process),
        ("filament", &r.filament),
    ] {
        let mut files = BTreeMap::new();
        index(&dir.join(kind), &mut files)?;
        let mut v = flat(&files, name, 0)?;
        if kind == "filament" {
            for (i, c) in r.colors.iter().enumerate() {
                v["default_filament_colour"] = json!([c]);
                v["from"] = json!("User");
                let p = out.join(format!("_filament{i}.json"));
                save(&p, &v)?;
                fils.push(p.display().to_string());
            }
        } else {
            if v.get("from").is_none() {
                v["from"] = json!("system")
            }
            let p = out.join(format!("_{kind}.json"));
            save(&p, &v)?;
            sets.push(p.display().to_string());
        }
    }
    Ok((sets.join(";"), fils.join(";")))
}
fn assemble(path: &Path, r: &Recipe) -> Result<()> {
    let mut files = archive::unpack(&read(path, 120 * MIB, false)?, false)?;
    let mut v = unique(files.get(PROFILE).context("PLATE")?)?;
    v["filament_map"] = json!(r.nozzle_map);
    v["filament_map_2"] = json!(r.nozzle_map);
    v["filament_map_mode"] = json!("Manual");
    v["filament_colour"] = json!(r.colors);
    v["flush_volumes_matrix"] = json!(r.purge);
    files.insert(PROFILE.into(), serde_json::to_vec(&v)?);
    let settings = std::str::from_utf8(files.get(SETTINGS).context("PLATE")?)?;
    let settings = Regex::new(r#"<metadata key="filament_map_mode" value="[^"]*"/>"#)?
        .replace_all(
            settings,
            format!(
                r#"<metadata key="filament_map_mode" value="Manual"/>
    <metadata key="filament_maps" value="{}"/>"#,
                r.nozzle_map.join(" ")
            ),
        )
        .into_owned();
    files.insert(SETTINGS.into(), settings.into_bytes());
    let model = std::str::from_utf8(files.get(MODEL).context("PLATE")?)?;
    let re = Regex::new(r#"(<item [^>]*transform=")[^"]*""#)?;
    ensure!(re.is_match(model), "PLATE");
    let new = re
        .replace_all(model, format!("${{1}}{}\"", r.transform))
        .into_owned();
    files.insert(MODEL.into(), new.into_bytes());
    write(path, &archive::pack(&files)?)
}
fn invoke(args: &[&str]) -> Result<()> {
    let marker = Path::new("/job/sliced/result.json");
    remove(marker)?;
    let mut cmd = Command::new("/opt/studio");
    cmd.args(["--debug", "1"]).args(args).stdout(Stdio::null());
    timed(&mut cmd, 590)?;
    ensure!(
        unique(&read(marker, 4 * MIB, false)?)?["return_code"] == 0,
        "SLICER"
    );
    Ok(())
}
pub fn worker(spec: &str) -> Result<()> {
    ensure!(
        env::current_dir()? == Path::new("/job") && env::current_exe()? == Path::new("/job/worker"),
        "PROGRAM"
    );
    let colors: Vec<_> = spec.split(',').collect();
    let r: Recipe = serde_json::from_value(evaluate("recipe", &json!(colors))?)?;
    let out = Path::new("/job/sliced");
    fs::create_dir(out)?;
    let (settings, filaments) = presets(Path::new("/opt/bbl"), out, &r)?;
    let mut args = vec![
        "--load-settings",
        &settings,
        "--load-filaments",
        &filaments,
        "--curr-bed-type",
        &r.bed,
    ];
    let slice = [
        "--slice",
        "0",
        "--outputdir",
        "/job/sliced",
        "--export-3mf",
        "job.3mf",
    ];
    if colors.len() == 1 {
        args.extend(slice);
        args.push("part0.stl");
        invoke(&args)?;
    } else {
        let ids = r.ids.join(",");
        args.extend([
            "--load-filament-ids",
            &ids,
            "--assemble",
            "--arrange",
            "0",
            "--orient",
            "0",
            "--outputdir",
            "/job/sliced",
            "--export-3mf",
            "job_input.3mf",
        ]);
        args.extend_from_slice(
            &["part0.stl", "part1.stl", "part2.stl", "part3.stl"][..colors.len()],
        );
        invoke(&args)?;
        let input = "/job/sliced/job_input.3mf";
        assemble(Path::new(input), &r)?;
        let mut arg = vec!["--curr-bed-type", r.bed.as_str()];
        arg.extend(slice);
        arg.push(input);
        invoke(&arg)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mesh_roundtrip() {
        let m = engine("mesh", &block()).unwrap();
        assert_eq!(engine("mesh", &m).unwrap(), m);
        let dims: V = serde_json::from_slice(&engine("dimensions", &m).unwrap()).unwrap();
        assert_eq!(dims, json!([16.0, 16.0, 5.0]));
        let mut changed = m.clone();
        changed[0] = 0;
        assert!(engine("dimensions", &changed).is_err());
        for x in [f32::NAN, f32::INFINITY, 10001.0] {
            let mut bad = m.clone();
            bad[96..100].copy_from_slice(&x.to_le_bytes());
            assert!(engine("mesh", &bad).is_err());
        }
        assert!(engine("mesh", &m[1..]).is_err());
        assert!(engine("mesh", b"G28").is_err());
    }
    #[test]
    fn plan_contract() {
        assert_eq!(
            evaluate(
                "plan",
                &json!(["plan", "clip", "white", "a.STL", "ABCDEF", "b.stl"])
            )
            .unwrap(),
            json!(["FFFFFF", "ABCDEF"])
        );
        for name in ["../file", "a/b", "-opt", "bad;", "bad space"] {
            assert_eq!(
                evaluate("plan", &json!(["plan", name, "blue", "demo.stl"])).unwrap(),
                json!([])
            );
        }
        for bad in [
            json!(["plan", "part", "white", "bad.gcode"]),
            json!(["plan", "part", "white", "a.stl", "FFFFFF", "b.stl"]),
        ] {
            assert_eq!(evaluate("plan", &bad).unwrap(), json!([]));
        }
    }
    #[test]
    fn isolation() {
        let cmd = container(Path::new("/example"), "sha256:example", &["FFFFFF".into()]).unwrap();
        let args: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        for flag in [
            "--network=none",
            "--cap-drop=ALL",
            "--read-only",
            "--pull=never",
            "--rm",
            "--security-opt=no-new-privileges",
        ] {
            assert!(args.contains(&flag))
        }
        assert_eq!(args.iter().filter(|s| **s == "--mount").count(), 1);
        assert!(args.ends_with(&["/job/worker", "__studio", "FFFFFF"]));
    }
    #[test]
    fn one_to_four_materials() {
        for n in 1..=4 {
            let colors = &["FFFFFF", "ABCDEF", "000000", "FFFF00"][..n];
            let r: Recipe =
                serde_json::from_value(evaluate("recipe", &json!(colors)).unwrap()).unwrap();
            assert_eq!(r.purge.len(), n * n);
            assert_eq!(r.colors.len(), n);
            assert_eq!(r.nozzle_map, vec!["1"; n]);
            if n > 1 {
                assert_eq!(r.purge[1], "300");
                assert_eq!(r.purge[n], "250")
            }
        }
    }
    #[test]
    fn multipart_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.3mf");
        let files = archive::Files::from([
            (PROFILE.into(), b"{}".to_vec()),
            (
                MODEL.into(),
                br#"<model><item transform="old" /></model>"#.to_vec(),
            ),
            (
                SETTINGS.into(),
                br#"<metadata key="filament_map_mode" value="Auto"/>"#.to_vec(),
            ),
        ]);
        write(&path, &archive::pack(&files).unwrap()).unwrap();
        let r = serde_json::from_value(evaluate("recipe", &json!(["FFFFFF", "000000"])).unwrap())
            .unwrap();
        assemble(&path, &r).unwrap();
        let f = archive::unpack(&fs::read(path).unwrap(), false).unwrap();
        assert!(
            std::str::from_utf8(&f[MODEL])
                .unwrap()
                .contains(&r.transform)
        );
        assert_eq!(
            unique(&f[PROFILE]).unwrap()["flush_volumes_matrix"],
            json!(["0", "300", "250", "0"])
        );
    }
    #[test]
    #[ignore = "requires a local, stock Studio profile directory"]
    fn stock_presets() -> Result<()> {
        let dir = PathBuf::from(env::var_os("BBL_PROFILES").context("set BBL_PROFILES")?);
        let tmp = tempfile::tempdir()?;
        for n in 1..=4 {
            let colors = &["FFFFFF", "000000", "ABCDEF", "FFFF00"][..n];
            let r = serde_json::from_value(evaluate("recipe", &json!(colors))?)?;
            let (a, b) = presets(&dir, tmp.path(), &r)?;
            ensure!(a.split(';').count() == 2 && b.split(';').count() == n);
            for p in a.split(';').chain(b.split(';')) {
                let v = unique(&fs::read(p)?)?;
                ensure!(v.get("inherits").is_none() && v.get("include").is_none());
            }
        }
        Ok(())
    }
}

// Build a non-printing, in-memory archive using installed stock template strings.
// No Studio process, printer or local account is used.
#[cfg(test)]
#[test]
#[ignore = "requires local BBL_PROFILES"]
fn stock_archive_round_trip() -> Result<()> {
    let (f, colors) = stock_fixture()?;
    let code = &f[archive::GCODE];
    let (prepared, body) = archive::prepare(
        &archive::pack(&f)?,
        "fixture",
        &json!([5, 5, 0.24]),
        &colors,
    )?;
    let inspect = |b: &[u8]| archive::inspect(b, "fixture", &json!([5, 5, 0.24]), &colors);
    let job = inspect(&body)?;
    assert_eq!(prepared, job);
    assert_eq!(job["minutes"], 1);
    let clean = archive::unpack(&body, true)?;
    assert_eq!(&clean[archive::GCODE], code);
    for key in [
        "nozzle_temperature",
        "machine_start_gcode",
        "layer_height",
        "curr_bed_type",
    ] {
        let mut changed = clean.clone();
        let mut bad = unique(&f[PROFILE])?;
        bad[key] = json!(["changed"]);
        changed.insert(PROFILE.into(), serde_json::to_vec(&bad)?);
        assert!(inspect(&archive::pack(&changed)?).is_err());
    }
    let mut bad = clean;
    bad.get_mut(archive::GCODE).unwrap()[1] = 0;
    assert!(inspect(&archive::pack(&bad)?).is_err());
    Ok(())
}

#[cfg(test)]
pub fn stock_fixture() -> Result<(archive::Files, [String; 1])> {
    let dir = PathBuf::from(env::var_os("BBL_PROFILES").context("set BBL_PROFILES")?);
    let tmp = tempfile::tempdir()?;
    let recipe: Recipe = serde_json::from_value(evaluate("recipe", &json!(["FFFFFF"]))?)?;
    presets(&dir, tmp.path(), &recipe)?;
    let mut cfg = json!({"printer_model":"Bambu Lab A1","nozzle_diameter":["0.6"],"curr_bed_type":"Textured PEI Plate","layer_height":"0.24",
        "filament_type":["PLA"],"filament_settings_id":["Bambu PLA Basic @BBL A1"],"filament_colour":["#FFFFFF"],
        "nozzle_temperature":["220"],"nozzle_temperature_initial_layer":["220"],"textured_plate_temp":["65"],
        "textured_plate_temp_initial_layer":["65"],"filament_max_volumetric_speed":["21"],
        "nozzle_temperature_range_high":["240"],"nozzle_temperature_range_low":["190"],"before_layer_change_gcode":""});
    for preset in ["_machine.json", "_process.json", "_filament0.json"] {
        let settings = unique(&fs::read(tmp.path().join(preset))?)?;
        for (k, v) in settings.as_object().unwrap() {
            if k.ends_with("_gcode") {
                cfg[k] = v.clone()
            }
        }
    }
    let code=b";===== machine: A1\n; printer_model = Bambu Lab A1\n; nozzle_diameter = 0.6\n; curr_bed_type = Textured PEI Plate\n; filament_colour = #FFFFFF\n; total layer number: 1\nM620 S0A\nM104 S220\nM190 S65\n; CHANGE_LAYER\n; Z_HEIGHT: 0.24\n; FEATURE: Outer wall\nG1 X50 Y50\nG1 X55 E1\nM104 S0\nM140 S0\n";
    let checksum = hex(&openssl::hash::hash(
        openssl::hash::MessageDigest::md5(),
        code,
    )?);
    let f=archive::Files::from([
        (PROFILE.into(),serde_json::to_vec(&cfg)?),(archive::GCODE.into(),code.to_vec()),
        (format!("{}.md5",archive::GCODE),checksum.into_bytes()),
        (MODEL.into(),b"<model><resources><object/></resources><build></build></model>".to_vec()),
        (SETTINGS.into(),br#"<config><object/><plate><metadata key="gcode_file" value="Metadata/plate_1.gcode"/><model_instance/></plate></config>"#.to_vec()),
        ("Metadata/slice_info.config".into(),br##"<config><plate><metadata key="index" value="1"/><metadata key="printer_model_id" value=""/><metadata key="nozzle_diameters" value="0.6"/><metadata key="outside" value="false"/><metadata key="prediction" value="60"/><metadata key="weight" value="2.0"/><filament id="1" type="PLA" color="#FFFFFF" used_g="2.0"/></plate></config>"##.to_vec())]);
    let colors = ["FFFFFF".to_owned()];
    Ok((f, colors))
}
