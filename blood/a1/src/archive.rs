//! Format boundary. Never extract archive paths or accept an external toolpath.
use super::*;
use regex::Regex;
use serde::{
    Deserialize,
    de::{Error, MapAccess, SeqAccess, Visitor},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
};
use xmltree::Element;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const GCODE: &str = "Metadata/plate_1.gcode";
pub const PROFILE: &str = "Metadata/project_settings.config";
pub const MODEL: &str = "3D/3dmodel.model";
pub const SETTINGS: &str = "Metadata/model_settings.config";
const INFO: &str = "Metadata/slice_info.config";
pub type Files = BTreeMap<String, Vec<u8>>;

struct Unique(V);
struct Strict;
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(Strict)
    }
}
impl<'de> Visitor<'de> for Strict {
    type Value = Unique;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "JSON with unique keys")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> std::result::Result<Unique, M::Error> {
        let mut out = serde_json::Map::new();
        while let Some((k, v)) = m.next_entry::<String, Unique>()? {
            if out.insert(k, v.0).is_some() {
                return Err(M::Error::custom("duplicate key"));
            }
        }
        Ok(Unique(V::Object(out)))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> std::result::Result<Unique, S::Error> {
        let mut a = Vec::new();
        while let Some(v) = seq.next_element::<Unique>()? {
            a.push(v.0)
        }
        Ok(Unique(V::Array(a)))
    }
    fn visit_str<E: Error>(self, s: &str) -> std::result::Result<Unique, E> {
        Ok(Unique(json!(s)))
    }
    fn visit_u64<E: Error>(self, n: u64) -> std::result::Result<Unique, E> {
        Ok(Unique(json!(n)))
    }
    fn visit_i64<E: Error>(self, n: i64) -> std::result::Result<Unique, E> {
        Ok(Unique(json!(n)))
    }
    fn visit_f64<E: Error>(self, n: f64) -> std::result::Result<Unique, E> {
        Ok(Unique(json!(n)))
    }
    fn visit_bool<E: Error>(self, b: bool) -> std::result::Result<Unique, E> {
        Ok(Unique(json!(b)))
    }
    fn visit_unit<E: Error>(self) -> std::result::Result<Unique, E> {
        Ok(Unique(V::Null))
    }
}
pub fn unique(data: &[u8]) -> Result<V> {
    Ok(serde_json::from_slice::<Unique>(data)?.0)
}

pub fn unpack(b: &[u8], final_plate: bool) -> Result<Files> {
    let mut z = ZipArchive::new(Cursor::new(b))?;
    ensure!(
        (1..=120).contains(&z.len()) && !z.has_duplicate_names() && !z.has_overlapping_entries()?,
        "PLATE"
    );
    let mut out = Files::new();
    let mut names = BTreeSet::new();
    let mut remaining = 120 * MIB;
    for i in 0..z.len() {
        let f = z.by_index(i)?;
        let n = f.name()?.into_owned();
        ensure!(
            !n.is_empty()
                && n.len() <= 192
                && n.is_ascii()
                && f.name_raw() == n.as_bytes()
                && !n.starts_with('/')
                && !n.contains("..")
                && !n.contains([':', '\\', '\0'])
                && names.insert(n.to_ascii_lowercase())
                && !f.is_symlink()
                && !f.encrypted()
                && matches!(
                    f.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                ),
            "PLATE"
        );
        if n.to_ascii_lowercase().ends_with(".gcode") {
            ensure!(n == GCODE, "PLATE")
        }
        let max = if n == GCODE || (!final_plate && n.starts_with("3D/")) {
            100 * MIB
        } else {
            4 * MIB
        };
        let size = usize::try_from(f.size())?;
        ensure!(size <= remaining && size <= max, "PLATE");
        remaining -= size;
        let mut bytes = Vec::with_capacity(size);
        f.take((size + 1) as u64).read_to_end(&mut bytes)?;
        ensure!(bytes.len() == size, "PLATE");
        out.insert(n, bytes);
    }
    Ok(out)
}
pub fn pack(files: &Files) -> Result<Vec<u8>> {
    let mut z = ZipWriter::new(Cursor::new(Vec::new()));
    for (n, b) in files {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if n.ends_with('/') {
            ensure!(b.is_empty(), "PLATE");
            z.add_directory(n, options)?
        } else {
            z.start_file(n, options)?;
            z.write_all(b)?
        }
    }
    Ok(z.finish()?.into_inner())
}
fn field<'a>(files: &'a Files, key: &str) -> Result<&'a [u8]> {
    Ok(files.get(key).context("PLATE")?)
}
fn xml(data: &[u8]) -> Result<Element> {
    ensure!(
        data.len() <= 2 * MIB && !data.contains(&0) && !data.windows(2).any(|w| w == b"<!"),
        "PLATE"
    );
    Ok(Element::parse(data)?)
}
fn items<'a>(e: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> {
    e.children
        .iter()
        .filter_map(|c| c.as_element())
        .filter(move |c| c.name == name)
}
fn only_plate(e: &Element) -> Result<&Element> {
    let mut it = items(e, "plate");
    let p = it.next().context("PLATE")?;
    ensure!(it.next().is_none(), "PLATE");
    Ok(p)
}
fn attr<'a>(e: &'a Element, key: &str) -> Result<&'a str> {
    Ok(e.attributes.get(key).context("PLATE")?)
}
fn meta(e: &Element) -> Result<BTreeMap<String, String>> {
    let mut m = BTreeMap::new();
    for c in items(e, "metadata") {
        ensure!(
            m.insert(attr(c, "key")?.into(), attr(c, "value")?.into())
                .is_none(),
            "PLATE"
        )
    }
    Ok(m)
}
fn warnings(e: &Element) -> bool {
    !e.name.eq_ignore_ascii_case("error")
        && (!e.name.eq_ignore_ascii_case("warning")
            || e.attributes
                .get("msg")
                .is_some_and(|s| s == "not_support_traditional_timelapse"))
        && e.children
            .iter()
            .filter_map(|x| x.as_element())
            .all(warnings)
}
fn as_xml(e: &Element) -> Result<Vec<u8>> {
    let mut b = vec![];
    e.write(&mut b)?;
    Ok(b)
}
fn rewrite(files: &mut Files, colors: &[String]) -> Result<()> {
    let mut settings = xml(field(files, SETTINGS)?)?;
    ensure!(
        meta(only_plate(&settings)?)?
            .get("gcode_file")
            .is_some_and(|v| v == GCODE),
        "PLATE"
    );
    settings.children.retain(|x| {
        !x.as_element()
            .is_some_and(|e| matches!(e.name.as_str(), "object" | "assemble"))
    });
    settings
        .get_mut_child("plate")
        .context("PLATE")?
        .children
        .retain(|x| !x.as_element().is_some_and(|e| e.name == "model_instance"));
    files.insert(SETTINGS.into(), as_xml(&settings)?);
    let model = std::str::from_utf8(field(files, MODEL)?)?;
    let re = Regex::new(r"(?s)<resources\b.*?</build>")?;
    ensure!(re.find_iter(model).count() == 1, "PLATE");
    let stripped = re.replace(model, "<resources/>\n <build/>").into_owned();
    ensure!(
        !Regex::new(r"<(?:[\w.-]+:)?object\b")?.is_match(&stripped),
        "PLATE"
    );
    Element::parse(stripped.as_bytes())?;
    files.retain(|n, _| !n.starts_with("3D/"));
    files.insert(MODEL.into(), stripped.into_bytes());
    let mut info = xml(field(files, INFO)?)?;
    let p = info.get_mut_child("plate").context("PLATE")?;
    for e in p.children.iter_mut().filter_map(|x| x.as_mut_element()) {
        if e.name == "metadata"
            && attr(e, "key")? == "printer_model_id"
            && attr(e, "value")?.is_empty()
        {
            e.attributes.insert("value".into(), "N2S".into());
        }
        if e.name == "filament" && colors.len() == 1 && attr(e, "id")? == "1" {
            e.attributes
                .insert("color".into(), format!("#{}", colors[0]));
        }
    }
    files.insert(INFO.into(), as_xml(&info)?);
    Ok(())
}
pub fn prepare(b: &[u8], colors: &[String]) -> Result<Vec<u8>> {
    let mut files = unpack(b, false)?;
    let before = digest(field(&files, GCODE)?);
    rewrite(&mut files, colors)?;
    let data = pack(&files)?;
    ensure!(
        data.len() <= 32 * MIB && digest(field(&unpack(&data, true)?, GCODE)?) == before,
        "PLATE"
    );
    Ok(data)
}

fn profile(cfg: &V, n: usize) -> Result<()> {
    let mut hashes = json!({});
    for k in [
        "machine_start_gcode",
        "machine_end_gcode",
        "change_filament_gcode",
        "filament_start_gcode",
        "filament_end_gcode",
        "layer_change_gcode",
        "before_layer_change_gcode",
        "time_lapse_gcode",
        "machine_pause_gcode",
    ] {
        let values = match &cfg[k] {
            V::Array(a) => a.as_slice(),
            s => std::slice::from_ref(s),
        };
        ensure!(
            (1..=4).contains(&values.len()) && values.iter().all(|v| v == &values[0]),
            "POLICY"
        );
        hashes[k] = json!(digest(string(&values[0])?.as_bytes()));
    }
    check(
        "profile",
        &serde_json::to_vec(&json!({"config":cfg,"count":n,"templates":hashes}))?,
    )
}
fn amount(s: &str) -> Result<f64> {
    ensure!(
        Regex::new(r"^[0-9]{1,6}(?:\.[0-9]{1,6})?$")?.is_match(s),
        "PLATE"
    );
    Ok(s.parse()?)
}
pub fn inspect(body: &[u8], name: &str, dims: &V, colors: &[String]) -> Result<V> {
    ensure!(
        body.len() <= 32 * MIB && (1..=4).contains(&colors.len()),
        "PLATE"
    );
    let f = unpack(body, true)?;
    let cfg = unique(field(&f, PROFILE)?)?;
    profile(&cfg, colors.len())?;
    let summary = xml(field(&f, INFO)?)?;
    ensure!(warnings(&summary), "PLATE");
    let p = only_plate(&summary)?;
    let m = meta(p)?;
    let get = |key: &str| m.get(key).map(String::as_str).context("PLATE");
    ensure!(
        get("index")? == "1"
            && get("printer_model_id")? == "N2S"
            && get("nozzle_diameters")? == "0.6"
            && matches!(get("outside")?, "0" | "false"),
        "PLATE"
    );
    let settings = xml(field(&f, SETTINGS)?)?;
    ensure!(
        meta(only_plate(&settings)?)?
            .get("gcode_file")
            .is_some_and(|s| s == GCODE),
        "PLATE"
    );
    let g = field(&f, GCODE)?;
    let hash = openssl::hash::hash(openssl::hash::MessageDigest::md5(), g)?;
    ensure!(
        hex(&hash)
            .eq_ignore_ascii_case(std::str::from_utf8(field(&f, &format!("{GCODE}.md5"))?)?.trim()),
        "PLATE"
    );
    let text = std::str::from_utf8(g)?;
    ensure!(
        text.contains(";===== machine: A1")
            && !text.contains("G1 X10.1 Y200")
            && !text.contains('\0'),
        "PLATE"
    );
    let mut headers = BTreeMap::new();
    let mut layers = 0u64;
    let mut heights = 0;
    let mut top = 0f64;
    let mut declared = None;
    let mut tools = BTreeSet::new();
    let tool = Regex::new(r"^M620 S([0-9]+)A\b")?;
    for line in text.lines() {
        if line == "; CHANGE_LAYER" {
            layers += 1
        }
        if let Some(s) = line.strip_prefix("; total layer number: ") {
            ensure!(declared.replace(s).is_none(), "PLATE")
        }
        if let Some(s) = line.strip_prefix("; Z_HEIGHT: ") {
            ensure!(s.bytes().all(|c| c.is_ascii_digit() || c == b'.'), "PLATE");
            heights += 1;
            top = top.max(s.parse()?);
        }
        if let Some((k, v)) = line.strip_prefix("; ").and_then(|s| s.split_once(" = "))
            && matches!(
                k,
                "printer_model" | "nozzle_diameter" | "curr_bed_type" | "filament_colour"
            )
        {
            ensure!(
                v.is_ascii() && headers.insert(k, v.trim()).is_none(),
                "PLATE"
            );
        }
        if line.starts_with("M620 ")
            && let Some(c) = tool.captures(line)
        {
            tools.insert(c[1].parse::<u64>()?.checked_add(1).context("PLATE")?);
        }
    }
    ensure!(
        declared == Some(layers.to_string().as_str())
            && headers.get("printer_model") == Some(&"Bambu Lab A1")
            && headers.get("nozzle_diameter") == Some(&"0.6")
            && headers.get("curr_bed_type") == Some(&"Textured PEI Plate"),
        "PLATE"
    );
    let labels: Vec<_> = headers
        .get("filament_colour")
        .context("PLATE")?
        .split(';')
        .collect();
    ensure!(cfg["filament_colour"] == json!(labels), "COLORS");
    let grams = amount(get("weight")?)?;
    let seconds = get("prediction")?.parse::<u64>()?;
    let mut used = vec![0f64; colors.len()];
    for filament in items(p, "filament") {
        let idx = attr(filament, "id")?.parse::<usize>()?;
        ensure!(
            idx > 0
                && idx <= colors.len()
                && used[idx - 1] == 0.0
                && attr(filament, "type")? == "PLA"
                && attr(filament, "color")?.eq_ignore_ascii_case(&format!("#{}", colors[idx - 1])),
            "COLORS"
        );
        used[idx - 1] = amount(attr(filament, "used_g")?)?;
        ensure!(used[idx - 1] > 0.0, "PLATE");
    }
    check(
        "plate",
        &serde_json::to_vec(
            &json!({"weight":grams,"seconds":seconds,"height":top,"model_height":dims[2],
        "colors":colors,"labels":labels,"used":used,"tools":tools,"layers":layers,"heights":heights}),
        )?,
    )?;
    check(if colors.len() > 1 { "multi" } else { "single" }, g)?;
    let filaments: Vec<_> = colors
        .iter()
        .enumerate()
        .map(|(i, c)| json!({"id":i+1,"rgb":format!("#{c}"),"material":"PLA","grams":used[i]}))
        .collect();
    Ok(
        json!({"name":name,"profile":"A1 0.6 mm / Textured PEI","sha256":digest(body),"bytes":body.len(),"mm":dims,
        "grams":grams,"minutes":seconds.div_ceil(60),"layers":layers,"filaments":filaments}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_duplicates_and_directives() {
        assert!(unique(br#"{"nested":{"id":1,"id":2}}"#).is_err());
        assert!(xml(b"<!DOCTYPE x><x/>").is_err());
        assert!(!warnings(
            &xml(b"<x><plate><warning msg='bad'/></plate></x>").unwrap()
        ));
        assert!(warnings(
            &xml(b"<x><warning msg='not_support_traditional_timelapse'/></x>").unwrap()
        ));
    }
    #[test]
    fn reject_extra_toolpaths_and_ambiguous_names() {
        for k in ["../outside", "second.gcode", "A", "bad:name"] {
            let f = Files::from([("a".into(), vec![1]), (k.into(), vec![2])]);
            if let Ok(b) = pack(&f) {
                assert!(unpack(&b, true).is_err(), "{k}")
            }
        }
    }
    #[test]
    fn validate_crc() {
        let f = Files::from([("a".into(), vec![42; 2000])]);
        let mut b = pack(&f).unwrap();
        assert_eq!(unpack(&b, true).unwrap(), f);
        let mut cursor = ZipArchive::new(Cursor::new(&b)).unwrap();
        let offset = cursor.by_index(0).unwrap().data_start().unwrap() as usize;
        drop(cursor);
        b[offset] ^= 42;
        assert!(unpack(&b, true).is_err())
    }
}
