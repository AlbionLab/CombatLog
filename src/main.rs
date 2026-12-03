mod decode;
mod params;
mod tracker;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use combatlog::record::{EXTENSION, Record, Writer};
use combatlog::text::{clock, short, stamp};
use meter_core::CaptureFrame;
use meter_core::capture::pcap::PcapFile;

use decode::Decoder;
use tracker::Tracker;

const HELP: &str = "combatlog - records Albion Online combat and party traffic for analysis

usage:
  combatlog [options]           capture live until Ctrl+C
  combatlog --pcap FILE         read a pcap file instead
  combatlog devices             list capture devices

options:
  --device NAME    capture device (default: every interface)
  --out DIR        where logs go (default: ./logs)
  --all            log every decoded message, not only the ones Albion Meter reads
  --quiet          no periodic summary
";

struct Options {
    device: Option<String>,
    out: PathBuf,
    pcap: Option<PathBuf>,
    all: bool,
    quiet: bool,
}

fn parse() -> Result<Option<Options>, String> {
    let mut options = Options { device: None, out: PathBuf::from("logs"), pcap: None, all: false, quiet: false };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("combatlog {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "devices" => {
                for device in meter_capture::devices() {
                    println!("{:<24} {}", device.name, device.description);
                }
                return Ok(None);
            }
            "--device" => options.device = Some(value("--device")?),
            "--out" => options.out = PathBuf::from(value("--out")?),
            "--pcap" => options.pcap = Some(PathBuf::from(value("--pcap")?)),
            "--all" => options.all = true,
            "--quiet" => options.quiet = true,
            other => return Err(format!("unknown argument: {other} (see --help)")),
        }
    }
    Ok(Some(options))
}

fn now_us() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64)
}

struct Session {
    decoder: Decoder,
    tracker: Tracker,
    log: Writer,
    path: PathBuf,
    all: bool,
    records: Vec<Record>,
}

impl Session {
    fn feed(&mut self, frame: &CaptureFrame) {
        let Self { decoder, tracker, log, all, records, .. } = self;
        decoder.feed(frame, |t, direction, wire| {
            if *all || tracker::tracked(wire) {
                log.write(&Record::Packet {
                    t,
                    dir: direction.as_str().into(),
                    kind: params::kind(wire).into(),
                    code: params::code(wire),
                    result: wire.return_code.map(i64::from),
                    params: params::params(wire),
                });
            }
            tracker.observe(t, direction, wire, records);
            for record in records.drain(..) {
                log.write(&record);
            }
        });
    }

    fn close(self) -> ExitCode {
        match self.log.finish() {
            Ok(()) => {
                println!("written to {}", self.path.display());
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("cannot finish {}: {error}", self.path.display());
                ExitCode::FAILURE
            }
        }
    }

    fn print_notes(&mut self, time: i64) {
        for note in self.tracker.notes.drain(..) {
            println!("[{}] {note}", clock(time));
        }
    }

    fn summary(&self, time: i64) {
        let c = self.decoder.counters;
        println!(
            "[{}] {} frames, {} messages ({} encrypted), {} hits, {} lines",
            clock(time),
            c.frames,
            c.messages,
            c.encrypted,
            self.tracker.hits,
            self.log.records
        );
        let mut rows: Vec<_> = self.tracker.totals.iter().filter(|(_, t)| t.damage + t.healing > 0.0).collect();
        rows.sort_by(|a, b| (b.1.damage + b.1.healing).total_cmp(&(a.1.damage + a.1.healing)));
        for (name, totals) in rows.into_iter().take(10) {
            let top = totals.targets.iter().max_by(|a, b| a.1.total_cmp(b.1));
            let top = top.map_or(String::new(), |(target, value)| format!("  top: {target} {}", short(*value)));
            println!("    {name:<20} dmg {:>8}  heal {:>8}{top}", short(totals.damage), short(totals.healing));
        }
    }
}

#[cfg(windows)]
fn prepare_windows() -> bool {
    use meter_capture::elevation::{is_administrator, restart_elevated};
    if !is_administrator() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if restart_elevated(&args) {
            return false;
        }
        eprintln!("capture needs administrator rights");
        return false;
    }
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let rule = "CombatLog (packet capture)";
    let netsh = |args: &[&str]| std::process::Command::new("netsh").args(args).output().is_ok_and(|o| o.status.success());
    if !netsh(&["advfirewall", "firewall", "show", "rule", &format!("name={rule}")]) {
        netsh(&["advfirewall", "firewall", "add", "rule", &format!("name={rule}"), "dir=in", "action=allow", &format!("program={program}"), "enable=yes", "profile=any"]);
    }
    true
}

fn main() -> ExitCode {
    let options = match parse() {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };

    let started = now_us();
    let path = options.out.join(format!("combatlog-{}.{EXTENSION}", stamp(started)));
    let log = match std::fs::create_dir_all(&options.out).and_then(|()| Writer::create(&path)) {
        Ok(log) => log,
        Err(error) => {
            eprintln!("cannot create {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let mut session = Session { decoder: Decoder::new(), tracker: Tracker::default(), log, path, all: options.all, records: Vec::new() };

    if let Some(path) = &options.pcap {
        let mut file = match PcapFile::open(path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("cannot read {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        };
        session.log.write(&Record::Session { t: started, version: env!("CARGO_PKG_VERSION").into(), source: path.display().to_string() });
        let mut frame = CaptureFrame::default();
        let mut last = started;
        loop {
            match file.read_into(&mut frame) {
                Ok(true) => {
                    last = frame.timestamp_us;
                    session.feed(&frame);
                    session.print_notes(last);
                }
                Ok(false) => break,
                Err(error) => {
                    eprintln!("{}: {error}", path.display());
                    break;
                }
            }
        }
        session.summary(last);
        return session.close();
    }

    #[cfg(windows)]
    if !prepare_windows() {
        return ExitCode::FAILURE;
    }
    let devices = meter_capture::devices();
    let Some(device) = options.device.clone().or_else(|| meter_capture::default_device(&devices)) else {
        eprintln!("no capture device found (see `combatlog devices`)");
        return ExitCode::FAILURE;
    };
    let mut source = match meter_capture::open(&device) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("cannot capture on {device}: {error}");
            if cfg!(target_os = "linux") && error.is_permission() {
                eprintln!("run it with sudo, or once: sudo setcap cap_net_raw,cap_net_admin+eip {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default());
            }
            return ExitCode::FAILURE;
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));

    session.log.write(&Record::Session { t: started, version: env!("CARGO_PKG_VERSION").into(), source: device.clone() });
    println!("combatlog {} on {device}", env!("CARGO_PKG_VERSION"));
    println!("writing {}", session.path.display());
    println!("Ctrl+C to stop\n");

    let mut frame = CaptureFrame::default();
    let mut flushed = Instant::now();
    let mut reported = Instant::now();
    let mut seen = 0;
    while !stop.load(Ordering::SeqCst) {
        match source.read(&mut frame) {
            Ok(meter_capture::Read::Frame) => session.feed(&frame),
            Ok(meter_capture::Read::Idle) => {}
            Ok(meter_capture::Read::Ended) => {
                eprintln!("the capture on {device} ended");
                break;
            }
            Err(error) => {
                eprintln!("capture failed: {error}");
                break;
            }
        }
        session.print_notes(now_us());
        if flushed.elapsed() >= Duration::from_secs(1) {
            session.log.flush();
            flushed = Instant::now();
        }
        if !options.quiet && reported.elapsed() >= Duration::from_secs(10) {
            if session.tracker.hits != seen {
                seen = session.tracker.hits;
                session.summary(now_us());
            }
            reported = Instant::now();
        }
    }
    session.log.write(&Record::End { t: now_us() });
    session.summary(now_us());
    session.close()
}
