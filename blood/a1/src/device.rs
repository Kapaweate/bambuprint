//! Pinned, read-only LAN adapters. No start or arbitrary publish interface.
use super::*;
use openssl::{
    nid::Nid,
    ssl::{Ssl, SslContextBuilder, SslMethod, SslStream, SslVerifyMode},
};
use serde::{Deserialize, Serialize};
use std::{
    io::IsTerminal,
    net::{Ipv4Addr, SocketAddr, TcpStream},
};

#[derive(Serialize, Deserialize)]
pub struct Device {
    address: Ipv4Addr,
    pub unit: String,
    pub public_pin: String,
    code: String,
}
impl Device {
    fn validate(self) -> Result<Self> {
        ensure!(
            self.address.is_private()
                && valid_id(&self.public_pin, 64)
                && (8..=32).contains(&self.unit.len())
                && self.unit.bytes().all(|b| b.is_ascii_alphanumeric())
                && (4..=32).contains(&self.code.len())
                && self.code.bytes().all(|c| c.is_ascii_graphic()),
            "SETUP_REQUIRED"
        );
        Ok(self)
    }
}
pub fn config(root: &Path) -> Result<Device> {
    serde_json::from_slice::<Device>(&read(&root.join("device.json"), 16384, true)?)?.validate()
}
pub fn setup(root: &Path) -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "LOCKED"
    );
    let d = Device {
        address: rpassword::prompt_password("Printer LAN address: ")?.parse()?,
        unit: rpassword::prompt_password("Printer serial: ")?,
        public_pin: rpassword::prompt_password("Verified certificate SHA-256: ")?
            .replace(':', "")
            .to_ascii_lowercase(),
        code: rpassword::prompt_password("LAN access code: ")?,
    }
    .validate()?;
    write(&root.join("device.json"), &serde_json::to_vec(&d)?)
}
fn verify_peer(d: &Device, der: &[u8], cn: Option<&[u8]>) -> Result<()> {
    ensure!(
        digest(der) == d.public_pin && cn.is_none_or(|v| v == d.unit.as_bytes()),
        "SETUP_REQUIRED"
    );
    Ok(())
}
fn connect(d: &Device, port: u16) -> Result<SslStream<TcpStream>> {
    let deadline = Duration::from_secs(if port == 6000 { 7 } else { 5 });
    let tcp = TcpStream::connect_timeout(&SocketAddr::from((d.address, port)), deadline)?;
    tcp.set_write_timeout(Some(deadline))?;
    tcp.set_read_timeout(Some(deadline))?;
    let mut ctx = SslContextBuilder::new(SslMethod::tls_client())?;
    // The exact pre-verified DER certificate replaces web PKI for this local device.
    ctx.set_verify(SslVerifyMode::NONE);
    let sock = Ssl::new(&ctx.build())?
        .connect(tcp)
        .map_err(|_| anyhow::anyhow!("NO_STATUS"))?;
    let cert = sock.ssl().peer_certificate().context("NO_STATUS")?;
    let cn = if port == 8883 {
        let mut entries = cert.subject_name().entries_by_nid(Nid::COMMONNAME);
        let entry = entries.next().context("NO_STATUS")?;
        ensure!(entries.next().is_none(), "NO_STATUS");
        Some(entry.data().as_slice())
    } else {
        None
    };
    verify_peer(d, &cert.to_der()?, cn)?;
    Ok(sock)
}
trait Wire: Read + Write {
    fn deadline(&self, end: Instant) -> Result<()>;
}
impl Wire for SslStream<TcpStream> {
    fn deadline(&self, end: Instant) -> Result<()> {
        self.get_ref().set_read_timeout(Some(
            end.checked_duration_since(Instant::now())
                .context("NO_STATUS")?,
        ))?;
        Ok(())
    }
}
fn exact(s: &mut impl Wire, mut b: &mut [u8], end: Instant) -> Result<()> {
    while !b.is_empty() {
        s.deadline(end)?;
        let n = s.read(b)?;
        ensure!(n > 0 && Instant::now() <= end, "NO_STATUS");
        b = &mut b[n..];
    }
    Ok(())
}
fn field(b: &[u8]) -> Vec<u8> {
    [&(b.len() as u16).to_be_bytes()[..], b].concat()
}
fn send(sock: &mut impl Write, h: u8, data: &[u8]) -> Result<()> {
    let n = data.len();
    ensure!((1..16384).contains(&n), "INVALID");
    let mut frame = vec![h];
    if n < 128 {
        frame.push(n as u8)
    } else {
        frame.extend([(n as u8 & 127) | 128, (n >> 7) as u8]);
    }
    frame.extend(data);
    sock.write_all(&frame)?;
    Ok(())
}
fn packet(sock: &mut impl Wire, end: Instant) -> Result<(u8, Vec<u8>)> {
    let mut h = [0];
    exact(sock, &mut h, end)?;
    let mut n = 0usize;
    for i in 0..3 {
        let mut b = [0];
        exact(sock, &mut b, end)?;
        n |= usize::from(b[0] & 127) << (7 * i);
        if b[0] & 128 == 0 {
            ensure!(n <= 262144, "NO_STATUS");
            let mut buf = vec![0; n];
            exact(sock, &mut buf, end)?;
            return Ok((h[0], buf));
        }
    }
    bail!("NO_STATUS")
}
fn status(sock: &mut impl Wire, d: &Device) -> Result<V> {
    let client = format!("a1-view-{}", std::process::id());
    send(
        sock,
        0x10,
        &[
            field(b"MQTT"),
            vec![4, 194, 0, 30],
            field(client.as_bytes()),
            field(b"bblp"),
            field(d.code.as_bytes()),
        ]
        .concat(),
    )?;
    let end = Instant::now() + Duration::from_secs(8);
    ensure!(packet(sock, end)? == (32, vec![0, 0]), "NO_STATUS");
    let topic = field(format!("device/{}/report", d.unit).as_bytes());
    let frames: Vec<u8> = serde_json::from_slice(&engine("requests", d.unit.as_bytes())?)?;
    ensure!(
        frames.first() == Some(&0x82) && frames.len() < 256,
        "NO_STATUS"
    );
    sock.write_all(&frames)?;
    for _ in 0..30 {
        let (h, b) = packet(sock, end)?;
        if h == 0x90 {
            ensure!(b == [0, 1, 0], "NO_STATUS");
            continue;
        }
        if h != 0x30 || !b.starts_with(&topic) {
            continue;
        }
        let obj = archive::unique(&b[topic.len()..])?;
        let p = &obj["print"];
        if check("complete", &serde_json::to_vec(p)?).is_err() {
            continue;
        }
        return Ok(p.clone());
    }
    bail!("NO_STATUS")
}
pub fn report(root: &Path) -> Result<V> {
    let d = config(root)?;
    status(&mut connect(&d, 8883)?, &d)
}
fn camera(sock: &mut impl Wire, d: &Device) -> Result<Vec<u8>> {
    let mut auth = [0; 80];
    auth[0] = 64;
    auth[5] = 48;
    auth[16..20].copy_from_slice(b"bblp");
    auth[48..48 + d.code.len()].copy_from_slice(d.code.as_bytes());
    sock.write_all(&auth)?;
    let end = Instant::now() + Duration::from_secs(12);
    let mut header = [0; 16];
    exact(sock, &mut header, end)?;
    let size = u32::from_le_bytes(header[..4].try_into()?) as usize;
    ensure!((1024..=393216).contains(&size), "CAMERA");
    let mut frame = vec![0; size];
    exact(sock, &mut frame, end)?;
    ensure!(
        frame.starts_with(&[255, 216, 255]) && frame.ends_with(&[255, 217]),
        "CAMERA"
    );
    Ok(frame)
}
pub fn photo(root: &Path) -> Result<Vec<u8>> {
    let d = config(root)?;
    camera(&mut connect(&d, 6000)?, &d)
}
pub fn utc(t: u64) -> String {
    let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
    unsafe {
        libc::gmtime_r(&(t as libc::time_t), &mut tm);
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}
pub fn project(p: &V, start: u64) -> Result<V> {
    let age = now().checked_sub(start).context("NO_STATUS")?;
    let v = evaluate(
        "live",
        &json!({"report":p,"age_s":age,"observed_at":utc(start)}),
    )?;
    ensure!(
        v["status"]["can_start"] == false
            && v["status"]["age_s"] == age
            && v["display"].is_string(),
        "NO_STATUS"
    );
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[derive(Default)]
    struct Fake {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }
    impl Read for Fake {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = b.len().min(7);
            self.input.read(&mut b[..n])
        }
    }
    impl Write for Fake {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.output.write(b)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Wire for Fake {
        fn deadline(&self, end: Instant) -> Result<()> {
            ensure!(end > Instant::now());
            Ok(())
        }
    }
    fn fixture() -> Device {
        Device {
            unit: "example123".into(),
            code: "fictional".into(),
            public_pin: digest(b"fixture"),
            address: Ipv4Addr::new(10, 0, 0, 1),
        }
    }
    fn data() -> V {
        json!({"command":"push_status","gcode_state":"IDLE","nozzle_diameter":"0.6","nozzle_type":"hardened_steel","bed_target_temper":0,"nozzle_target_temper":0,
        "nozzle_temper":35,"bed_temper":25,"print_error":0,"hms":[],"subtask_name":"do-not-display",
        "ams":{"ams":[{"id":"0","tray":[{"id":"0","tray_color":"FFFFFFFF","tray_type":"PLA"},{"id":"1","tray_color":"000000FF","tray_type":"PLA"},{"id":"2"},{"id":"3"}]}]}})
    }
    fn peer(p: V, unit: &str, h: u8) -> Fake {
        let mut b = vec![32, 2, 0, 0, 144, 3, 0, 1, 0];
        send(
            &mut b,
            h,
            &[
                field(format!("device/{unit}/report").as_bytes()),
                json!({"print":p}).to_string().into_bytes(),
            ]
            .concat(),
        )
        .unwrap();
        Fake {
            input: Cursor::new(b),
            ..Fake::default()
        }
    }
    #[test]
    fn pin_and_serial() {
        let d = fixture();
        verify_peer(&d, b"fixture", Some(d.unit.as_bytes())).unwrap();
        assert!(verify_peer(&d, b"changed", None).is_err());
        assert!(verify_peer(&d, b"fixture", Some(b"other")).is_err());
    }
    #[test]
    fn single_fresh_report() {
        let d = fixture();
        let mut f = peer(data(), &d.unit, 48);
        assert_eq!(status(&mut f, &d).unwrap(), data());
        assert!(
            f.output
                .ends_with(br#"{"pushing":{"sequence_id":"0","command":"pushall"}}"#)
        );
        for mut bad in [
            peer(data(), &d.unit, 49),
            peer(data(), "other", 48),
            peer(json!({"command":"push_status"}), &d.unit, 48),
            Fake::default(),
        ] {
            assert!(status(&mut bad, &d).is_err());
        }
    }
    #[test]
    fn camera_protocol() {
        let mut jpeg = vec![255, 216, 255];
        jpeg.resize(1200, 1);
        jpeg.extend([255, 217]);
        let mut response = (jpeg.len() as u32).to_le_bytes().to_vec();
        response.resize(16, 0);
        response.extend_from_slice(&jpeg);
        let mut f = Fake {
            input: Cursor::new(response),
            ..Fake::default()
        };
        assert_eq!(camera(&mut f, &fixture()).unwrap(), jpeg);
        assert_eq!(f.output.len(), 80);
        assert_eq!(&f.output[0..8], &[64, 0, 0, 0, 0, 48, 0, 0]);
        assert_eq!(&f.output[16..20], b"bblp");
        assert!(camera(&mut Fake::default(), &fixture()).is_err());
    }
    #[test]
    fn projected_status() {
        let v = project(&data(), now()).unwrap();
        assert_eq!(v["status"]["reported_state"], "IDLE");
        assert!(v["status"]["progress"].is_null());
        assert_eq!(v["status"]["can_start"], false);
        assert!(!v.to_string().contains("do-not-display"));
        for (k, bad) in [
            ("bed_temper", json!(400)),
            ("hms", json!("")),
            ("layer_num", json!(-1)),
            ("print_error", json!(false)),
            ("gcode_state", json!("RUNNING")),
        ] {
            let mut p = data();
            p[k] = bad;
            assert!(project(&p, now()).is_err(), "{k}");
        }
    }
    fn preflight(p: V) -> String {
        String::from_utf8(
            engine(
                "preflight",
                json!({"report":p,"colors":["000000","FFFFFF"]})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap(),
        )
        .unwrap()
    }
    #[test]
    fn preflight_matrix() {
        assert_eq!(preflight(data()), "[[1,2],[2,1]]");
        for (k, bad) in [
            ("hms", json!([{}])),
            ("hms", V::Null),
            ("print_error", json!(true)),
            ("print_error", json!(1)),
            ("nozzle_temper", json!(61)),
            ("bed_temper", json!(46)),
            ("bed_temper", json!(0)),
            ("nozzle_temper", json!("30")),
            ("nozzle_type", json!("unknown")),
            ("nozzle_diameter", json!("0.4")),
            ("nozzle_target_temper", json!(200)),
            ("bed_target_temper", json!(65)),
            ("ams", json!({})),
        ] {
            let mut p = data();
            p[k] = bad;
            assert!(!preflight(p).starts_with('['), "{k}");
        }
        for s in ["RUNNING", "FAILED", "PAUSE", "OFFLINE", "UNKNOWN"] {
            let mut p = data();
            p["gcode_state"] = json!(s);
            assert_eq!(preflight(p), "BUSY")
        }
        let mut p = data();
        p["ams"]["ams"][0]["tray"][2] = json!({"id":"2","tray_color":"FFFFFFFF","tray_type":"PLA"});
        assert_eq!(preflight(p), "AMS");
    }
}
