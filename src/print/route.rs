//! Local, synchronous transport for the Blood mapping engine. No paths,
//! printer identifiers, credentials or callbacks cross this boundary.
use super::{EXTERNAL_TRAY, Mapping, Plate, Selection, Slot, Tray};
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;

const MAX_REPLY: usize = 1 << 20;

struct Buffers {
    request: Vec<u8>,
    response: Vec<u8>,
}
thread_local! {
    static BUFFERS:RefCell<Buffers>=RefCell::new(Buffers{
        request:Vec::with_capacity(256),
        response:vec![0;2048],
    });
}

fn word(buf: &mut Vec<u8>, value: usize) -> Result<()> {
    buf.extend_from_slice(&u32::try_from(value)?.to_le_bytes());
    Ok(())
}
fn material(buf: &mut Vec<u8>, id: u32, kind: &str, color: &str) -> Result<()> {
    buf.extend_from_slice(&id.to_le_bytes());
    for field in [kind, color] {
        word(buf, field.len())?;
        buf.extend_from_slice(field.as_bytes());
    }
    Ok(())
}

fn encode(
    buf: &mut Vec<u8>,
    plate: &Plate,
    loaded: &[Tray<'_>],
    count: usize,
    pairs: &[(u32, Slot)],
) -> Result<()> {
    buf.clear();
    for n in [count, plate.filaments.len(), loaded.len(), pairs.len()] {
        word(buf, n)?;
    }
    for f in &plate.filaments {
        material(buf, f.id, &f.kind, &f.color)?;
    }
    for t in loaded {
        material(buf, t.slot.tray_id().try_into()?, t.kind, t.color)?;
    }
    for (id, s) in pairs {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&s.tray_id().to_le_bytes());
    }
    Ok(())
}

fn next_word(bytes: &mut &[u8]) -> Result<u32> {
    let head = bytes.split_off(..4).context("truncated routing reply")?;
    Ok(u32::from_le_bytes(head.try_into()?))
}

fn string(bytes: &mut &[u8], n: usize) -> Result<String> {
    let field = bytes.split_off(..n).context("invalid mapping length")?;
    Ok(std::str::from_utf8(field)?.to_owned())
}

fn decode(mut b: &[u8]) -> Result<Selection> {
    let mode = next_word(&mut b)?;
    let count = next_word(&mut b)? as usize;
    let legacy = next_word(&mut b)? as usize;
    let addresses = next_word(&mut b)? as usize;
    let info = next_word(&mut b)? as usize;
    ensure!(mode <= 1 && count <= b.len() / 8, "invalid routing header");
    let mut pairs = Vec::with_capacity(count);
    for _ in 0..count {
        let id = next_word(&mut b)?;
        let n = i32::try_from(next_word(&mut b)?)?;
        ensure!(n <= EXTERNAL_TRAY, "invalid slot");
        pairs.push((
            id,
            if n == EXTERNAL_TRAY {
                Slot::External
            } else {
                Slot::Ams(n)
            },
        ));
    }
    let mapping = Mapping {
        ams_mapping: string(&mut b, legacy)?,
        ams_mapping2: string(&mut b, addresses)?,
        ams_mapping_info: string(&mut b, info)?,
        use_ams: mode == 1,
    };
    ensure!(b.is_empty(), "trailing routing data");
    Ok((pairs, mapping))
}

pub(super) fn run(
    plate: &Plate,
    loaded: &[Tray<'_>],
    count: usize,
    pairs: Option<&[(u32, Slot)]>,
    suggest: bool,
) -> Result<Selection> {
    let op = if suggest {
        "suggest-v1"
    } else if pairs.is_some() {
        "select-v1"
    } else {
        "route-v1"
    };
    BUFFERS.with(|cell| {
        let mut scratch = cell.try_borrow_mut().context("nested mapping call")?;
        let Buffers { request, response } = &mut *scratch;
        encode(request, plate, loaded, count, pairs.unwrap_or_default())?;
        let n = crate::bridge::call_into(op, request, response)?;
        if n > response.len() {
            // Only resize for an explicit, bounded size response. A trap,
            // invalid request or empty response already returned an error.
            ensure!(n <= MAX_REPLY, "oversized mapping");
            response.resize(n, 0);
            ensure!(
                crate::bridge::call_into(op, request, response)? == n,
                "inconsistent mapping length"
            );
        }
        let (chosen, mapping) = decode(&response[..n])?;
        if !suggest {
            for s in [
                &mapping.ams_mapping,
                &mapping.ams_mapping2,
                &mapping.ams_mapping_info,
            ] {
                ensure!(
                    s.starts_with('[') && s.ends_with(']'),
                    "missing plugin array"
                );
            }
        }
        Ok((chosen, mapping))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threemf::Filament;

    #[test]
    fn malformed_buffers_fail_closed() {
        let mut data = vec![];
        let p = Plate {
            filaments: vec![Filament {
                id: 1,
                kind: "PLA".into(),
                color: "#ffffff".into(),
                used_g: "1".into(),
            }],
            ..Plate::default()
        };
        encode(&mut data, &p, &[], 1, &[(1, Slot::External)]).unwrap();
        let mut out = [0xa5; 512];
        for i in 0..data.len() {
            assert!(crate::bridge::call_into("select-v1", &data[..i], &mut out).is_err());
        }
        for at in [0, 4, 8, 12, 20, data.len() - 4] {
            let mut changed = data.clone();
            changed[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(crate::bridge::call_into("select-v1", &changed, &mut out).is_err());
        }
        let mut bad = data.clone();
        bad[24] = 255;
        assert!(crate::bridge::call_into("select-v1", &bad, &mut out).is_err());
        assert!(crate::bridge::call_into("route-v1", &data, &mut out).is_err());
        let n = crate::bridge::call_into("select-v1", &data, &mut out[..16]).unwrap();
        assert!(n > 16 && n < out.len());
        assert!(out.iter().all(|&v| v == 0xa5));
        assert_eq!(
            n,
            crate::bridge::call_into("select-v1", &data, &mut out).unwrap()
        );
        assert!(decode(&out[..n]).is_ok());
        for i in 0..n {
            assert!(decode(&out[..i]).is_err());
        }
        assert!(decode(&out[..n + 1]).is_err());
        for at in [0, 4, 8, 12, 16, 24] {
            let mut bad = out;
            bad[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(decode(&bad[..n]).is_err());
        }
        data.push(0);
        assert!(crate::bridge::call_into("select-v1", &data, &mut out).is_err());
    }

    #[test]
    fn buffer_growth_is_bounded_and_call_state_is_independent() {
        let p = Plate::default();
        let pairs = [(65, Slot::Ams(0))];
        let (selected, m) = run(&p, &[], 65, Some(&pairs), false).unwrap();
        assert_eq!(selected, pairs);
        let info: Vec<serde_json::Value> = serde_json::from_str(&m.ams_mapping_info).unwrap();
        assert_eq!(info.len(), 65);
        assert_eq!(info[64]["ams"], 0);
        assert!(run(&p, &[], 4097, Some(&[]), false).is_err());
        let (empty, m) = run(&p, &[], 0, None, false).unwrap();
        assert!(empty.is_empty() && !m.use_ams);
        assert_eq!(m.ams_mapping_info, "[]");
        assert_eq!(m.ams_mapping2, "[]");
        assert_eq!(m.ams_mapping, "[]");
    }
}
