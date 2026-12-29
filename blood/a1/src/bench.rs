//! Run with the stock BBL_PROFILES directory. No physical or cloud I/O.
use super::*;

#[test]
#[ignore = "offline benchmark, requires local BBL_PROFILES"]
fn inspect_plates() -> Result<()> {
    let (files, colors) = studio::stock_fixture()?;
    for count in [100, 100_000] {
        let mut f = files.clone();
        let program = String::from_utf8(f[archive::GCODE].clone())?.replace(
            "G1 X55 E1\n",
            &"G1 X30.123 Y25 E0.1 F1000\nG1 X25 Y30.432 E0.2 F1234\n".repeat(count / 2),
        );
        assert_eq!(program.matches(" E0.").count(), count);
        let md5 = openssl::hash::hash(openssl::hash::MessageDigest::md5(), program.as_bytes())?;
        f.insert(format!("{}.md5", archive::GCODE), hex(&md5).into_bytes());
        f.insert(archive::GCODE.into(), program.into_bytes());
        let raw = archive::pack(&f)?;
        let prepare = || archive::prepare(&raw, "fixture", &json!([5, 5, 0.24]), &colors);
        let (_, body) = prepare()?;
        let inspect = |b: &[u8]| archive::inspect(b, "fixture", &json!([5, 5, 0.24]), &colors);
        let expected = inspect(&body)?;
        assert_eq!(expected["grams"], 2.0);
        assert_eq!(expected["layers"], 1);
        for op in ["inspect", "prepare_and_inspect"] {
            for i in 0..=5 {
                let start = Instant::now();
                let result = if op == "inspect" {
                    inspect(&body)?
                } else {
                    prepare()?.0
                };
                let elapsed = start.elapsed().as_nanos();
                // ZIP timestamps and ordering of XML attributes may vary between writes.
                for field in [
                    "name",
                    "profile",
                    "mm",
                    "grams",
                    "minutes",
                    "layers",
                    "filaments",
                ] {
                    assert_eq!(expected[field], result[field]);
                }
                if i > 0 {
                    println!("TRIAL,{op},{count},{elapsed}");
                }
            }
        }
    }
    Ok(())
}
