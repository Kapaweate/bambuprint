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
// Feed decoded XML fields to Blood. Use xmltree to preserve namespaces,
// unknown elements and attribute escaping when applying the edit stream.
fn push_field(dst: &mut Vec<u8>, s: &str) -> Result<()> {
    dst.extend_from_slice(&u32::try_from(s.len())?.to_le_bytes());
    dst.extend_from_slice(s.as_bytes());
    Ok(())
}

fn edit_field<'a>(bytes: &mut &'a [u8]) -> Result<&'a str> {
    let n = bytes.iter().position(|&b| b == 0).context("PLATE")?;
    let (s, rest) = bytes.split_at(n);
    *bytes = &rest[1..];
    Ok(std::str::from_utf8(s)?)
}

#[derive(Default)]
struct Edits {
    input: Vec<u8>,
    output: Vec<u8>,
}

impl Edits {
    fn apply(&mut self, op: &str, parent: &mut Element, color: Option<&str>) -> Result<()> {
        let input = &mut self.input;
        input.clear();
        if op == "xml-summary" {
            push_field(input, color.unwrap_or_default())?;
        }
        let mut cap = 1usize;
        for child in parent.children.iter().filter_map(|n| n.as_element()) {
            push_field(input, &child.name)?;
            cap += 1;
            if op == "xml-summary" {
                let flags = input.len();
                input.push(0);
                for (bit, k) in ["key", "value", "id"].iter().enumerate() {
                    if let Some(v) = child.attributes.get(*k) {
                        input[flags] |= 1 << bit;
                        push_field(input, v)?;
                    }
                }
                // Longest edit payload is "color\0#RRGGBB\0".
                cap += 14;
            }
        }
        ensure!(cap <= 12 * MIB, "PLATE");
        self.output.resize(cap, 0);
        let n = bridge::call_into(op, input, &mut self.output)?;
        let result = self.output.get(..n).context("PLATE")?;
        let mut stream = result.strip_prefix(&[1]).context("PLATE")?;
        let mut drop_any = false;
        // Record removals by consuming the element's name. An XML name
        // cannot be empty, and non-element nodes never receive an edit.
        for child in parent
            .children
            .iter_mut()
            .filter_map(|n| n.as_mut_element())
        {
            match stream.split_off_first().context("PLATE")? {
                0 => (),
                1 if op != "xml-summary" => {
                    child.name.clear();
                    drop_any = true;
                }
                2 if op == "xml-summary" => {
                    let key = edit_field(&mut stream)?;
                    let val = edit_field(&mut stream)?;
                    ensure!(matches!(key, "value" | "color"), "PLATE");
                    child.attributes.insert(key.into(), val.into());
                }
                _ => bail!("PLATE"),
            }
        }
        ensure!(stream.is_empty(), "PLATE");
        if drop_any {
            parent
                .children
                .retain(|n| n.as_element().is_none_or(|e| !e.name.is_empty()));
        }
        Ok(())
    }
}

fn rewrite(files: &mut Files, colors: &[String]) -> Result<()> {
    let mut settings = xml(field(files, SETTINGS)?)?;
    ensure!(
        meta(only_plate(&settings)?)?
            .get("gcode_file")
            .is_some_and(|v| v == GCODE),
        "PLATE"
    );
    let mut edits = Edits::default();
    edits.apply("xml-settings", &mut settings, None)?;
    edits.apply(
        "xml-plate",
        settings.get_mut_child("plate").context("PLATE")?,
        None,
    )?;

    let model = field(files, MODEL)?;
    let mut stripped = vec![0; model.len().saturating_add(22).min(4 * MIB)];
    let len = bridge::call_into("xml-model", model, &mut stripped)?;
    ensure!(len <= stripped.len(), "PLATE");
    stripped.truncate(len);
    // Keep the original independent Unicode-aware residual-object check.
    static OBJECT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"<(?:[\w.-]+:)?object\b").expect("constant object pattern")
    });
    let text = std::str::from_utf8(&stripped)?;
    // Every match has one of these literal prefixes. Avoid initializing
    // the Unicode regex for the usual geometry-free result.
    if text.contains("<object") || text.contains(":object") {
        ensure!(!OBJECT.is_match(text), "PLATE");
    }
    Element::parse(stripped.as_slice())?;

    let mut info = xml(field(files, INFO)?)?;
    only_plate(&info)?;
    let color = match colors {
        [one] => Some(one.as_str()),
        _ => None,
    };
    edits.apply(
        "xml-summary",
        info.get_mut_child("plate").context("PLATE")?,
        color,
    )?;
    let settings = as_xml(&settings)?;
    let info = as_xml(&info)?;
    files.retain(|n, _| !n.starts_with("3D/"));
    files.insert(MODEL.into(), stripped);
    files.insert(SETTINGS.into(), settings);
    files.insert(INFO.into(), info);
    Ok(())
}
pub fn prepare(b: &[u8], name: &str, dims: &V, colors: &[String]) -> Result<(V, Vec<u8>)> {
    let mut files = unpack(b, false)?;
    let before = digest(field(&files, GCODE)?);
    rewrite(&mut files, colors)?;
    let data = pack(&files)?;
    drop(files);
    // Reopen and verify the final archive. Share that decode with inspection
    // only here. Confirmation always reopens the exact saved plate.
    ensure!(data.len() <= 32 * MIB, "PLATE");
    let checked = unpack(&data, true)?;
    ensure!(digest(field(&checked, GCODE)?) == before, "PLATE");
    let job = inspect_files(&data, name, dims, colors, checked)?;
    Ok((job, data))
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
pub fn inspect(body: &[u8], name: &str, dims: &V, colors: &[String]) -> Result<V> {
    ensure!(
        body.len() <= 32 * MIB && (1..=4).contains(&colors.len()),
        "PLATE"
    );
    inspect_files(body, name, dims, colors, unpack(body, true)?)
}
fn inspect_files(body: &[u8], name: &str, dims: &V, colors: &[String], f: Files) -> Result<V> {
    ensure!((1..=4).contains(&colors.len()), "PLATE");
    let cfg = unique(field(&f, PROFILE)?)?;
    profile(&cfg, colors.len())?;
    let summary = xml(field(&f, INFO)?)?;
    ensure!(warnings(&summary), "PLATE");
    let p = only_plate(&summary)?;
    let m = meta(p)?;
    let get = |key: &str| m.get(key).map(String::as_str).context("PLATE");
    let settings = xml(field(&f, SETTINGS)?)?;
    let links = meta(only_plate(&settings)?)?;
    let g = field(&f, GCODE)?;
    let hash = openssl::hash::hash(openssl::hash::MessageDigest::md5(), g)?;
    ensure!(
        hex(&hash)
            .eq_ignore_ascii_case(std::str::from_utf8(field(&f, &format!("{GCODE}.md5"))?)?.trim()),
        "PLATE"
    );
    // Blood scans exactly the bytes covered by the checksum. Metadata,
    // command validation and first-layer clearance share the traversal.
    let op = if colors.len() > 1 {
        "inspect_multi"
    } else {
        "inspect"
    };
    let scanned: V = serde_json::from_slice(&engine(op, g).context("PLATE")?)?;
    let layers = number(&scanned["layers"])?;
    let mut spools = vec![];
    for f in items(p, "filament") {
        ensure!(spools.len() < colors.len(), "COLORS");
        spools.push(json!({"id":attr(f,"id")?,"material":attr(f,"type")?,"color":attr(f,"color")?,"grams":attr(f,"used_g")?}));
    }
    let summary=evaluate("estimate",&json!({
        "index":get("index")?,"model":get("printer_model_id")?,"nozzle":get("nozzle_diameters")?,
        "outside":get("outside")?,"linked":links.get("gcode_file").context("PLATE")?,
        "grams":get("weight")?,"prediction":get("prediction")?,"spools":spools,
        "scan":scanned,"colors":colors,"model_height":dims[2],"profile_colors":cfg["filament_colour"]
    })).context("PLATE")?;
    let grams = summary["grams"].as_f64().context("PLATE")?;
    let seconds = number(&summary["seconds"])?;
    let used: Vec<f64> = serde_json::from_value(summary["used"].clone())?;
    ensure!(used.len() == colors.len(), "COLORS");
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
    fn rewrite_fixture() -> Files {
        Files::from([
            (SETTINGS.into(), br#"<config><object/><assemble/><plate><metadata key='gcode_file' value='Metadata/plate_1.gcode'/><model_instance/><other><model_instance/></other></plate><extra note='a &amp; b'/></config>"#.to_vec()),
            (MODEL.into(), b"<model><resources><object/></resources><build></build></model>".to_vec()),
            ("3D/Objects/part.model".into(),vec![1,2,3]),
            (INFO.into(), br##"<config><plate><metadata key='printer_model_id' value=''/><filament id='1' color='#112233'/><filament id='2' color='#ABCDEF'/><warning msg='unexpected'/></plate></config>"##.to_vec()),
            (GCODE.into(), b"unchanged".to_vec())
        ])
    }

    #[test]
    fn xml_edits_preserve_unrelated_data_and_warnings() -> Result<()> {
        let mut f = rewrite_fixture();
        rewrite(&mut f, &["00BEEF".into()])?;
        assert_eq!(f[GCODE], b"unchanged");
        assert_eq!(f[MODEL], b"<model><resources/>\n <build/></model>");
        assert!(!f.contains_key("3D/Objects/part.model"));
        let settings = xml(&f[SETTINGS])?;
        assert!(settings.get_child("object").is_none() && settings.get_child("assemble").is_none());
        let plate = only_plate(&settings)?;
        assert!(plate.get_child("model_instance").is_none());
        assert!(
            plate
                .get_child("other")
                .unwrap()
                .get_child("model_instance")
                .is_some()
        );
        assert_eq!(attr(settings.get_child("extra").unwrap(), "note")?, "a & b");
        let info = xml(&f[INFO])?;
        assert!(!warnings(&info));
        let plate = only_plate(&info)?;
        assert_eq!(meta(plate)?["printer_model_id"], "N2S");
        let slots: Vec<_> = items(plate, "filament")
            .map(|e| attr(e, "color").unwrap())
            .collect();
        assert_eq!(slots, ["#00BEEF", "#ABCDEF"]);
        Ok(())
    }

    #[test]
    fn multicolor_rewrite_keeps_spools_and_existing_model() -> Result<()> {
        let mut f = rewrite_fixture();
        f.insert(INFO.into(),br##"<config><plate><metadata value='other' key='printer_model_id'/><filament id='1' color='#112233'/><filament id='2' color='#ABCDEF'/></plate></config>"##.to_vec());
        let original = xml(&f[INFO])?;
        rewrite(&mut f, &["EE0000".into(), "00EE00".into()])?;
        assert_eq!(xml(&f[INFO])?, original);
        Ok(())
    }

    #[test]
    fn invalid_xml_cannot_commit_partial_edits() {
        for (path, data) in [
            (
                MODEL,
                "<model><resources/><build></build><p:object xmlns:p='urn:part'/></model>",
            ),
            (MODEL, "<model><resources/><build></build><object/></model>"),
            (MODEL, "<model><resources/><build></build></wrong>"),
            (
                MODEL,
                "<model><resources/><build></build><resources/><build></build></model>",
            ),
            (SETTINGS, "<config><plate/><plate/></config>"),
            (
                SETTINGS,
                "<config><plate><metadata key='gcode_file' value='other'/></plate></config>",
            ),
            (
                SETTINGS,
                "<config><plate><metadata key='gcode_file' value='Metadata/plate_1.gcode'/><metadata key='gcode_file' value='Metadata/plate_1.gcode'/></plate></config>",
            ),
            (
                INFO,
                "<config><plate><metadata key='printer_model_id'/></plate></config>",
            ),
            (INFO, "<config><plate><filament/></plate></config>"),
            (INFO, "<!DOCTYPE x><config><plate/></config>"),
            (INFO, "<config><plate/><plate/></config>"),
        ] {
            let mut f = rewrite_fixture();
            f.insert(path.into(), data.as_bytes().to_vec());
            let before = f.clone();
            assert!(rewrite(&mut f, &["FFFFFF".into()]).is_err(), "{data}");
            assert_eq!(f, before);
        }
    }
}
