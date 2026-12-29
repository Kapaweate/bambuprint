//! Sending a sliced project to a cloud printer through the plugin's `start_print`.

use crate::agent::{Agent, Event};
use crate::bridge::{engine, evaluate};
use crate::ffi::BpPrintParams;
use crate::printers::Printer;
use crate::threemf::{Plate, Project};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::ffi::CString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Tray id the printer uses for the external spool holder.
const EXTERNAL_TRAY: i32 = 254;

/// Where one project filament is loaded on the printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// Global AMS tray number: AMS unit * 4 + tray (AMS HT units use their own id, 128+).
    Ams(i32),
    External,
}

impl Slot {
    pub fn describe(self) -> String {
        match self {
            Slot::External => "External spool".into(),
            Slot::Ams(n) if n >= 128 => format!("AMS HT {}", n - 127),
            Slot::Ams(n) => format!("AMS {} tray {} (slot {n})", n / 4 + 1, n % 4 + 1),
        }
    }

    fn tray_id(self) -> i32 {
        match self {
            Slot::Ams(n) => n,
            Slot::External => EXTERNAL_TRAY,
        }
    }
}

fn pairs_from_engine(v: Value) -> Result<Vec<(u32, Slot)>> {
    let values: Vec<(u32, i32)> = serde_json::from_value(v)?;
    values
        .into_iter()
        .map(|(id, n)| {
            ensure!((0..=EXTERNAL_TRAY).contains(&n), "invalid slot");
            Ok((
                id,
                if n == EXTERNAL_TRAY {
                    Slot::External
                } else {
                    Slot::Ams(n)
                },
            ))
        })
        .collect()
}

pub fn parse_ams_spec(spec: &str, plate: &Plate) -> Result<Vec<(u32, Slot)>> {
    let ids: Vec<_> = plate.filaments.iter().map(|f| f.id).collect();
    let result=evaluate("manual",&json!({"spec":spec,"ids":ids}))
        .with_context(||format!("invalid --ams for plate {}. Use one slot per filament or filament:slot pairs with 0-15, 128-135 or ext",plate.index))?;
    pairs_from_engine(result)
}

/// A tray as reported by the printer.
#[derive(Debug, Clone)]
pub struct Tray {
    pub slot: Slot,
    pub kind: String,
    pub color: String,
    /// Bambu filament id of the loaded spool (e.g. GFA00), when known.
    pub info_idx: String,
}

impl Tray {
    pub fn describe(&self) -> String {
        let color = self.color.get(..6).unwrap_or(&self.color);
        format!("{}: {} #{color}", self.slot.describe(), self.kind)
    }
}

/// Loaded trays in the printer's status report, AMS units first, then the external spool.
pub fn trays(report: &Map<String, Value>) -> Vec<Tray> {
    let num = |v: Option<&Value>| {
        v.and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<i32>().ok())
                .or(v.as_i64().map(|n| n as i32))
        })
    };
    let mut out = Vec::new();
    if let Some(units) = report
        .get("ams")
        .and_then(|a| a.get("ams"))
        .and_then(Value::as_array)
    {
        for unit in units {
            let ams_id = num(unit.get("id")).unwrap_or(0);
            for tray in unit
                .get("tray")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let kind = tray
                    .get("tray_type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if kind.is_empty() {
                    continue;
                }
                let slot_id = num(tray.get("id")).unwrap_or(0);
                let slot = if ams_id >= 128 {
                    Slot::Ams(ams_id)
                } else {
                    Slot::Ams(ams_id * 4 + slot_id)
                };
                let color = tray
                    .get("tray_color")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let info_idx = tray
                    .get("tray_info_idx")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                out.push(Tray {
                    slot,
                    kind,
                    color,
                    info_idx,
                });
            }
        }
    }
    if let Some(vt) = report.get("vt_tray") {
        let kind = vt
            .get("tray_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !kind.is_empty() {
            let color = vt
                .get("tray_color")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            out.push(Tray {
                slot: Slot::External,
                kind,
                color,
                info_idx: vt
                    .get("tray_info_idx")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            });
        }
    }
    out
}

#[derive(Serialize)]
struct Material<'a> {
    id: i64,
    kind: &'a str,
    color: &'a str,
}
#[derive(Serialize)]
struct Materials<'a> {
    filaments: Vec<Material<'a>>,
    trays: Vec<Material<'a>>,
}
#[derive(Serialize)]
struct Assignment<'a> {
    count: usize,
    materials: Materials<'a>,
    pairs: Vec<(u32, i32)>,
}
#[derive(Deserialize)]
struct Response {
    pairs: Value,
    legacy: String,
    addresses: String,
    info: String,
    use_ams: bool,
}

fn materials<'a>(plate: &'a Plate, loaded: &'a [Tray]) -> Materials<'a> {
    Materials {
        filaments: plate
            .filaments
            .iter()
            .map(|f| Material {
                id: f.id.into(),
                kind: &f.kind,
                color: &f.color,
            })
            .collect(),
        trays: loaded
            .iter()
            .map(|t| Material {
                id: t.slot.tray_id().into(),
                kind: &t.kind,
                color: &t.color,
            })
            .collect(),
    }
}

pub fn auto_map(plate: &Plate, report: &Map<String, Value>) -> Result<Vec<(u32, Slot)>> {
    let loaded = trays(report);
    let input = serde_json::to_vec(&materials(plate, &loaded))?;
    checked_pairs(
        plate,
        &loaded,
        serde_json::from_slice(&engine("nearest", &input)?)?,
    )
}

fn checked_pairs(plate: &Plate, loaded: &[Tray], result: Value) -> Result<Vec<(u32, Slot)>> {
    let pairs = pairs_from_engine(result)?;
    if let Some(f) = plate.filaments.get(pairs.len()) {
        let have: Vec<String> = loaded
            .iter()
            .map(|t| format!("{} {}", t.kind, t.color))
            .collect();
        bail!(
            "no loaded tray matches filament {} ({} {}). Loaded: {}. Pick slots yourself with --ams (see bambuprint status).",
            f.id,
            f.kind,
            f.color,
            if have.is_empty() {
                "nothing".into()
            } else {
                have.join(", ")
            }
        );
    }
    ensure!(
        pairs.len() == plate.filaments.len(),
        "inconsistent tray mapping"
    );
    Ok(pairs)
}

/// Asks, filament by filament, which loaded tray to use. The automatic match is the default.
pub fn ask_map(plate: &Plate, report: Option<&Map<String, Value>>) -> Result<Vec<(u32, Slot)>> {
    let loaded = report.map(trays).unwrap_or_default();
    let suggested = report
        .and_then(|r| auto_map(plate, r).ok())
        .unwrap_or_default();
    let mut choices: Vec<(Slot, String)> = loaded
        .iter()
        .filter(|t| t.slot != Slot::External)
        .map(|t| (t.slot, t.describe()))
        .collect();
    let ext = loaded.iter().find(|t| t.slot == Slot::External);
    choices.push((
        Slot::External,
        ext.map(Tray::describe)
            .unwrap_or_else(|| "External spool".into()),
    ));
    let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();

    let mut out = Vec::new();
    for f in &plate.filaments {
        let default = suggested
            .iter()
            .find(|(id, _)| *id == f.id)
            .and_then(|(_, s)| choices.iter().position(|(c, _)| c == s));
        let title = format!("Filament #{} ({} {}): which tray?", f.id, f.kind, f.color);
        let i = crate::menu::choose(&title, &labels, default)?;
        out.push((f.id, choices[i].0));
    }
    Ok(out)
}

pub struct Mapping {
    pub ams_mapping: String,
    pub ams_mapping2: String,
    pub ams_mapping_info: String,
    pub use_ams: bool,
}

pub type Selection = (Vec<(u32, Slot)>, Mapping);

// In auto mode select the trays and build all three plugin arrays with one
// crossing. Manual and interactive modes supply their own selection.
pub fn build_mapping(
    project: &Project,
    plate: &Plate,
    pairs: Option<&[(u32, Slot)]>,
    report: Option<&Map<String, Value>>,
) -> Result<Selection> {
    let loaded = report.map(trays).unwrap_or_default();
    let request = Assignment {
        count: project.filament_count,
        materials: materials(plate, &loaded),
        pairs: pairs
            .unwrap_or_default()
            .iter()
            .map(|(id, s)| (*id, s.tray_id()))
            .collect(),
    };
    let op = if pairs.is_some() {
        "mapping"
    } else {
        "automatic"
    };
    let reply: Response = serde_json::from_slice(&engine(op, &serde_json::to_vec(&request)?)?)?;
    let chosen = if let Some(requested) = pairs {
        let actual = pairs_from_engine(reply.pairs)?;
        ensure!(requested == actual, "sender slot selection changed");
        actual
    } else {
        checked_pairs(plate, &loaded, reply.pairs)?
    };
    Ok((
        chosen,
        Mapping {
            ams_mapping: reply.legacy,
            ams_mapping2: reply.addresses,
            ams_mapping_info: reply.info,
            use_ams: reply.use_ams,
        },
    ))
}

pub struct PrintRequest<'a> {
    pub file: &'a Path,
    pub printer: &'a Printer,
    pub plate: u32,
    pub task_name: String,
    pub bed_type: String,
    pub mapping: Option<Mapping>,
    pub use_ams_without_mapping: bool,
    pub bed_leveling: bool,
    pub flow_cali: bool,
    pub vibration_cali: bool,
    pub layer_inspect: bool,
    pub timelapse: bool,
}

fn stage_name(stage: i32) -> &'static str {
    match stage {
        0 => "Creating print task",
        1 => "Uploading",
        2 => "Waiting for the cloud",
        3 => "Sending to printer",
        4 => "Recording task",
        5 => "Waiting for the printer",
        6 => "Sent",
        _ => "Error",
    }
}

pub fn describe_error(code: i32) -> &'static str {
    match code {
        -17 => "timed out",
        -18 => "cancelled",
        -26 => "the printer rejected the job signature",
        -3010 => "could not create the project in the cloud",
        -3020 | -3030 | -3100 => "uploading the file to Bambu's storage failed",
        -3040 | -3050 | -3060 => "the cloud did not confirm the upload",
        -3070 => "the file does not exist",
        -3080 => "could not get upload permission (is the login still valid?)",
        -3090 => "the file is larger than 1 GB",
        -3110 => "could not update the project in the cloud",
        -3120 => "the cloud refused to create the print task",
        -3130 => "the printer did not acknowledge the job",
        -3140 => "the printer's encryption state is not ready yet; try again",
        -1000 => "the plugin does not provide start_print",
        -1001 => "the plugin threw an exception",
        _ => "the cloud print failed",
    }
}

pub fn send(agent: &Agent, req: &PrintRequest) -> Result<()> {
    let c = |s: &str| CString::new(s.replace('\0', "")).unwrap();
    let file = c(&std::path::absolute(req.file)?.to_string_lossy());
    let dev_id = c(&req.printer.dev_id);
    let task = c(&req.task_name);
    let preset = c(&format!("{}_plate_{}", req.task_name, req.plate));
    let empty = c("");
    let (m0, m1, mi, use_ams) = match &req.mapping {
        Some(m) => (
            c(&m.ams_mapping),
            c(&m.ams_mapping2),
            c(&m.ams_mapping_info),
            m.use_ams,
        ),
        None => (
            empty.clone(),
            empty.clone(),
            empty.clone(),
            req.use_ams_without_mapping,
        ),
    };
    let nozzles = c("[]");
    let conn = c("cloud");
    let print_type = c("from_normal");
    let dev_name = c(&req.printer.name);
    let bed = c(&req.bed_type);

    let params = BpPrintParams {
        dev_id: dev_id.as_ptr(),
        task_name: task.as_ptr(),
        project_name: task.as_ptr(),
        preset_name: preset.as_ptr(),
        // A sliced .gcode.3mf carries its own config, so it serves as both files (as in Bambu Studio's
        // "print an exported file" path).
        filename: file.as_ptr(),
        config_filename: file.as_ptr(),
        plate_index: req.plate as i32,
        ams_mapping: m0.as_ptr(),
        ams_mapping2: m1.as_ptr(),
        ams_mapping_info: mi.as_ptr(),
        nozzles_info: nozzles.as_ptr(),
        connection_type: conn.as_ptr(),
        print_type: print_type.as_ptr(),
        dev_name: dev_name.as_ptr(),
        task_bed_type: bed.as_ptr(),
        task_bed_leveling: req.bed_leveling,
        task_flow_cali: req.flow_cali,
        task_vibration_cali: req.vibration_cali,
        task_layer_inspect: req.layer_inspect,
        task_record_timelapse: req.timelapse,
        task_use_ams: use_ams,
        auto_bed_leveling: if req.bed_leveling { 1 } else { 0 },
        auto_flow_cali: if req.flow_cali { 1 } else { 0 },
        auto_offset_cali: 0,
    };

    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
    }

    struct SendParams(BpPrintParams);
    // The pointers inside refer to CStrings that outlive the scoped thread below.
    unsafe impl Send for SendParams {}
    let boxed = SendParams(params);

    let result = std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            // Bind the whole wrapper so the closure captures it (not just its non-Send field).
            let p = boxed;
            agent.start_print(&p.0)
        });
        let mut last_line = String::new();
        let mut last_error: Option<(i32, String)> = None;
        let mut cancel_sent = false;
        while !worker.is_finished() {
            if interrupted.load(Ordering::SeqCst) && !cancel_sent {
                eprintln!("\nCancelling ...");
                agent.request_cancel(true);
                cancel_sent = true;
            }
            match agent.poll(Duration::from_millis(200)) {
                Some(Event::PrintStatus { stage, code, info }) => {
                    if !(0..=100).contains(&code) || stage == 7 {
                        last_error = Some((code, info));
                        continue;
                    }
                    let line = if stage == 1 && code > 0 {
                        format!("{} {code}%", stage_name(stage))
                    } else {
                        stage_name(stage).to_owned()
                    };
                    if line != last_line {
                        eprintln!("  {line}");
                        last_line = line;
                    }
                }
                Some(Event::PrintWait { job_info, .. }) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&job_info)
                        && let Some(id) = v.get("job_id")
                    {
                        eprintln!("  Job id {id}");
                    }
                }
                _ => {}
            }
        }
        (worker.join().unwrap_or(-1001), last_error)
    });

    match result {
        (0, _) => Ok(()),
        (code, detail) => {
            let mut msg = format!("print failed: {} (code {code})", describe_error(code));
            if let Some((c, info)) = detail.filter(|(_, i)| !i.trim().is_empty()) {
                msg.push_str(&format!("\n  plugin reported code {c}: {}", info.trim()));
            }
            bail!(msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threemf::Filament;

    fn plate() -> Plate {
        Plate {
            index: 1,
            has_gcode: true,
            filaments: vec![
                Filament {
                    id: 1,
                    kind: "PLA".into(),
                    color: "#FFFFFF".into(),
                    used_g: "1".into(),
                },
                Filament {
                    id: 3,
                    kind: "PETG".into(),
                    color: "#FF0000".into(),
                    used_g: "1".into(),
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn parses_specs() {
        let p = plate();
        assert_eq!(
            parse_ams_spec("2,ext", &p).unwrap(),
            vec![(1, Slot::Ams(2)), (3, Slot::External)]
        );
        assert_eq!(
            parse_ams_spec("3:5, 1:0", &p).unwrap(),
            vec![(3, Slot::Ams(5)), (1, Slot::Ams(0))]
        );
        assert!(parse_ams_spec("1", &p).is_err());
        assert!(parse_ams_spec("2:1", &p).is_err());
        assert!(parse_ams_spec("1,99", &p).is_err());
    }

    #[test]
    fn auto_maps_by_type_and_colour() {
        let report = json!({
            "ams": {"ams": [{"id": "0", "tray": [
                {"id": "0", "tray_type": "PLA", "tray_color": "000000FF"},
                {"id": "1", "tray_type": "PLA", "tray_color": "FEFEFEFF"},
                {"id": "2", "tray_type": "PETG", "tray_color": "EE1111FF"},
                {"id": "3"}
            ]}]}
        });
        let pairs = auto_map(&plate(), report.as_object().unwrap()).unwrap();
        assert_eq!(pairs, vec![(1, Slot::Ams(1)), (3, Slot::Ams(2))]);
    }

    #[test]
    fn builds_studio_style_mapping() {
        let project = Project {
            filament_count: 4,
            ..Default::default()
        };
        let (_, m) = build_mapping(
            &project,
            &plate(),
            Some(&[(1, Slot::Ams(5)), (3, Slot::External)]),
            None,
        )
        .unwrap();
        assert_eq!(m.ams_mapping, "[5,-1,-1,-1]");
        let v1: Value = serde_json::from_str(&m.ams_mapping2).unwrap();
        assert_eq!(v1[0], json!({"ams_id": 1, "slot_id": 1}));
        assert_eq!(v1[1], json!({"ams_id": 255, "slot_id": 255}));
        assert_eq!(v1[2], json!({"ams_id": 254, "slot_id": 0}));
        assert!(m.use_ams);
    }

    #[test]
    #[ignore = "offline performance comparison"]
    fn mapping_benchmark() {
        let project = Project {
            filament_count: 4,
            ..Default::default()
        };
        let p = plate();
        let report = json!({"ams":{"ams":[{"id":"0","tray":[
           {"id":"0","tray_type":p.filaments[0].kind,"tray_color":"FF0000FF"},
           {"id":"1","tray_type":p.filaments[1].kind,"tray_color":"00FF00FF"},
           {"id":"2","tray_type":p.filaments[0].kind,"tray_color":"888888FF"},
           {"id":"3","tray_type":p.filaments[1].kind,"tray_color":"FFFFFFFF"}]}]}});
        let r = report.as_object().unwrap();
        let one = || {
            let (_, m) = build_mapping(&project, &p, None, Some(std::hint::black_box(r))).unwrap();
            std::hint::black_box((m.ams_mapping, m.ams_mapping2, m.ams_mapping_info, m.use_ams))
        };
        let expected = one();
        println!("REFERENCE,{expected:?}");
        for i in 0..6 {
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                assert_eq!(one(), expected);
            }
            if i > 0 {
                println!(
                    "TRIAL,auto_map_and_encode,2,{}",
                    start.elapsed().as_nanos() / 1000
                );
            }
        }
    }
    #[test]
    fn sender_routing_matches_the_requested_trays() {
        let project = Project {
            filament_count: 4,
            ..Default::default()
        };
        let p = plate();
        for s in (0..=15).chain(128..=135) {
            let spec = format!("1:{s},3:EXT");
            let pairs = parse_ams_spec(&spec, &p).unwrap();
            let (_, mapping) = build_mapping(&project, &p, Some(&pairs), None).unwrap();
            let a: Value = serde_json::from_str(&mapping.ams_mapping).unwrap();
            let b: Value = serde_json::from_str(&mapping.ams_mapping2).unwrap();
            let info: Value = serde_json::from_str(&mapping.ams_mapping_info).unwrap();
            assert_eq!(a, json!([s, -1, -1, -1]));
            assert_eq!(b[0]["ams_id"], if s >= 128 { s } else { s / 4 });
            assert_eq!(b[0]["slot_id"], if s >= 128 { 0 } else { s % 4 });
            assert_eq!(info[0]["ams"], s);
            assert_eq!(info[2]["ams"], 254);
            assert_eq!(info[1]["ams"], -1);
        }
        let empty = Map::new();
        assert!(build_mapping(&project, &p, None, Some(&empty)).is_err());
        let ext = [(1, Slot::External), (3, Slot::External)];
        let (_, m) = build_mapping(&project, &p, Some(&ext), None).unwrap();
        assert!(!m.use_ams);
    }

    #[test]
    fn duplicate_color_nearest_match_never_reuses_a_tray() {
        let mut p = plate();
        p.filaments[1].kind = p.filaments[0].kind.clone();
        let r = json!({"ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_type":p.filaments[0].kind,"tray_color":"FFFFFF00"}]}]}});
        assert!(auto_map(&p, r.as_object().unwrap()).is_err());
        let text = "PLA \"A\" \\ B";
        p.filaments[0].kind = text.into();
        let (_, m) =
            build_mapping(&Project::default(), &p, Some(&[(1, Slot::Ams(0))]), None).unwrap();
        let info: Value = serde_json::from_str(&m.ams_mapping_info).unwrap();
        assert_eq!(info[0]["filamentType"], text);
    }
}
