//! `knxcfg rpc` against a copy of `tests/fixtures/project` (docs/rpc.md).
//!
//! The tests that need product data copy the BE-02001.02 knxprod from
//! `refs/knxprod/` into the copy's `vendor/` and are skipped without it.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_knxcfg");
const H2P: &str = "M-0083_H-182-0_HP-00B6-32-9642";
const KNXPROD: &str = "MDT_KP_BE_02_Universal_Interface_V32a.knxprod";

/// A copy of the fixture project, removed afterwards.
struct Project(PathBuf);

impl Project {
    fn new(with_product: bool) -> Option<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let knxprod = manifest.join("../../refs/knxprod").join(KNXPROD);
        if with_product && !knxprod.is_file() {
            eprintln!("skipped: {} not found", knxprod.display());
            return None;
        }
        let dir = std::env::temp_dir().join(format!(
            "knxcfg-rpc-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&manifest.join("tests/fixtures/project"), &dir);
        if with_product {
            std::fs::create_dir_all(dir.join("vendor")).unwrap();
            std::fs::copy(&knxprod, dir.join("vendor").join(KNXPROD)).unwrap();
        }
        Some(Project(dir))
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

/// A running `knxcfg rpc`.
struct Rpc {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
    next_id: u64,
    /// Events seen while waiting for responses.
    events: Vec<Value>,
}

impl Rpc {
    fn start(dir: &Path, interface: Option<&str>) -> Self {
        let mut cmd = Command::new(BIN);
        cmd.arg("-C").arg(dir).arg("rpc");
        if let Some(i) = interface {
            cmd.arg("--interface").arg(i);
        }
        // No global product store: only the project's vendor/.
        cmd.env("XDG_DATA_HOME", dir.join(".no-store"));
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
                if tx.send(v).is_err() {
                    break;
                }
            }
        });
        Rpc { child, stdin, lines, next_id: 1, events: Vec::new() }
    }

    fn send_line(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn next(&mut self, timeout: Duration) -> Value {
        self.lines.recv_timeout(timeout).expect("no message from knxcfg rpc")
    }

    /// The response to a request: `Ok(result)` or `Err(error)`.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_line(&json!({"id": id, "method": method, "params": params}).to_string());
        loop {
            let v = self.next(Duration::from_secs(30));
            if v.get("id") == Some(&json!(id)) {
                return match v.get("error") {
                    Some(e) => Err(e.clone()),
                    None => Ok(v["result"].clone()),
                };
            }
            self.events.push(v);
        }
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    fn error_code(&mut self, method: &str, params: Value) -> String {
        match self.call(method, params) {
            Ok(r) => panic!("{method} succeeded: {r}"),
            Err(e) => e["code"].as_str().unwrap().to_string(),
        }
    }

    /// Wait for an event that matches, taking earlier ones first.
    fn event(&mut self, timeout: Duration, matches: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.events.iter().position(&matches) {
            return self.events.remove(i);
        }
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let v = self.next(left);
            if matches(&v) {
                return v;
            }
            self.events.push(v);
        }
    }

    /// The events of a job until it ends, and its last event.
    fn job(&mut self, job: &Value, timeout: Duration) -> (Vec<Value>, Value) {
        let job = job.clone();
        let mut seen = Vec::new();
        loop {
            let v = self.event(timeout, |v| v["job"] == job);
            match v["event"].as_str() {
                Some("done") | Some("failed") => return (seen, v),
                _ => seen.push(v),
            }
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn hello_and_project() {
    let p = Project::new(false).unwrap();
    let mut rpc = Rpc::start(&p.0, None);
    let hello = rpc.ok("hello", json!({}));
    assert_eq!(hello["protocol"], 1);
    assert_eq!(hello["name"], "Test fixture");

    let project = rpc.ok("project.get", json!({}));
    assert_eq!(project["rev"], hello["rev"]);
    assert_eq!(project["groups"][0]["ga"], "0/0/10");
    assert_eq!(project["groups"][0]["dpt"], "DPST-1-1");
    // An object sends on its only (first) address.
    assert_eq!(project["groups"][0]["links"], json!([{"ia": "1.1.1", "object": 0, "send": true}]));
    assert_eq!(project["groups"][1]["links"], json!([]));
    assert_eq!(project["devices"][0]["ia"], "1.1.1");
    assert_eq!(project["devices"][0]["links"], 1);
    assert_eq!(project["topology"][0]["devices"], json!(["1.1.1"]));
    assert!(project["revs"]["devices/1.1.1.yaml"].is_string());
}

#[test]
fn protocol_errors() {
    let p = Project::new(false).unwrap();
    let mut rpc = Rpc::start(&p.0, None);
    rpc.send_line("not json");
    let v = rpc.next(Duration::from_secs(10));
    assert_eq!(v["error"]["code"], "parse_error");
    assert_eq!(rpc.error_code("no.such.method", json!({})), "unknown_method");
    assert_eq!(rpc.error_code("group.add", json!({})), "invalid_params");
    assert_eq!(rpc.error_code("group.add", json!({"ga": 5})), "invalid_params");
    assert_eq!(rpc.error_code("group.add", json!({"ga": "0/0/10"})), "failed", "exists already");
    assert_eq!(rpc.error_code("job.cancel", json!({"job": 9})), "failed");
}

#[test]
fn changes_and_conflicts() {
    let p = Project::new(false).unwrap();
    let mut rpc = Rpc::start(&p.0, None);
    let before = rpc.ok("project.get", json!({}));
    let stale = before["revs"]["groups.yaml"].clone();

    let added = rpc.ok("group.add", json!({"ga": "0/0/12", "name": "Hall dimming", "dpt": "3.007"}));
    assert_eq!(added["ga"], "0/0/12");
    assert_ne!(added["rev"], before["rev"]);
    let after = rpc.ok("project.get", json!({}));
    assert_eq!(after["rev"], added["rev"]);
    assert_eq!(after["groups"][2]["dpt"], "DPST-3-7");

    // A change made from a stale read is refused, and nothing is written.
    let code = rpc.error_code("group.update", json!({"ga": "0/0/12", "name": "Lost", "rev": stale}));
    assert_eq!(code, "conflict");
    assert_eq!(rpc.ok("project.get", json!({}))["rev"], added["rev"]);

    let rev = after["revs"]["groups.yaml"].clone();
    let r = rpc.ok("group.update", json!({"ga": "0/0/12", "name": "Hall dim", "unfiltered": true, "rev": rev}));
    assert_eq!(r["warnings"], json!([]));
    let g = &rpc.ok("project.get", json!({}))["groups"][2];
    assert_eq!((g["name"].clone(), g["unfiltered"].clone()), (json!("Hall dim"), json!(true)));
    assert!(std::fs::read_to_string(p.0.join("groups.yaml")).unwrap().contains("name: Hall dim\n"));

    assert_eq!(rpc.error_code("group.remove", json!({"ga": "0/0/10"})), "failed", "linked");
    let r = rpc.ok("group.remove", json!({"ga": "0/0/10", "force": true}));
    assert_eq!(r["removed_links"], json!(["1.1.1 #0"]));

    let r = rpc.ok("device.update", json!({"ia": "1.1.1", "name": "Hall input", "description": "by the door"}));
    assert_eq!(r["ia"], "1.1.1");
    let topology = std::fs::read_to_string(p.0.join("topology.yaml")).unwrap();
    assert!(topology.contains("name: Hall input\n") && topology.contains("description: by the door\n"), "{topology}");
}

/// A change by the CLI is announced to rpc clients.
#[test]
fn changed_event() {
    let p = Project::new(false).unwrap();
    let mut rpc = Rpc::start(&p.0, None);
    let rev = rpc.ok("hello", json!({}))["rev"].clone();
    let out = Command::new(BIN)
        .arg("-C")
        .arg(&p.0)
        .args(["group-add", "0/0/20", "--name", "From the CLI"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let changed = rpc.event(Duration::from_secs(10), |v| v["event"] == "changed");
    assert_ne!(changed["rev"], rev);
    assert_eq!(changed["rev"], rpc.ok("project.get", json!({}))["rev"]);
}

#[test]
fn device_form_and_parameters() {
    let Some(p) = Project::new(true) else { return };
    let mut rpc = Rpc::start(&p.0, None);
    let catalog = rpc.ok("catalog.list", json!({}));
    assert!(catalog["products"].as_array().unwrap().iter().any(|c| c["h2p"] == H2P && c["store"] == "vendor"));

    let dev = rpc.ok("device.get", json!({"ia": "1.1.1"}));
    assert_eq!(dev["hardware"], H2P);
    let pages = dev["pages"].as_array().unwrap();
    assert!(!pages.is_empty());
    let o0 = dev["objects"].as_array().unwrap().iter().find(|o| o["number"] == 0).unwrap().clone();
    assert_eq!(o0["links"], json!([{"ga": "0/0/10", "send": true}]));
    assert_eq!(o0["active"], true);

    // An enum field: set it to another option, then back to its default.
    let field = pages
        .iter()
        .flat_map(|p| p["sections"].as_array().unwrap())
        .flat_map(|s| s["fields"].as_array().unwrap())
        .find(|f| f["kind"] == "enum" && f["enabled"] == true && f["options"].as_array().unwrap().len() > 1)
        .unwrap()
        .clone();
    let id = field["id"].as_str().unwrap();
    let default = field["value"].as_str().unwrap();
    let other = field["options"].as_array().unwrap().iter().map(|o| o["value"].as_str().unwrap()).find(|v| *v != default).unwrap();
    let r = rpc.ok("device.set", json!({"ia": "1.1.1", "values": {id: other}, "rev": dev["rev"]}));
    assert_eq!(r["set"][0]["is_default"], false);
    let dev2 = rpc.ok("device.get", json!({"ia": "1.1.1"}));
    assert_ne!(dev2["rev"], dev["rev"]);
    // The old revision no longer fits.
    let code = rpc.error_code("device.set", json!({"ia": "1.1.1", "values": {id: default}, "rev": dev["rev"]}));
    assert_eq!(code, "conflict");
    let r = rpc.ok("device.set", json!({"ia": "1.1.1", "values": {id: default}, "rev": dev2["rev"]}));
    assert_eq!(r["set"][0]["is_default"], true);
    assert_eq!(rpc.error_code("device.set", json!({"ia": "1.1.1", "values": {id: "nonsense"}})), "failed");

    rpc.ok("link.add", json!({"ia": "1.1.1", "object": 0, "ga": "0/0/11", "send": true}));
    let o0 = rpc.ok("device.get", json!({"ia": "1.1.1"}))["objects"][0].clone();
    assert_eq!(o0["links"], json!([{"ga": "0/0/10", "send": false}, {"ga": "0/0/11", "send": true}]));
    // The other value than the product's is stored, the product's is not.
    let flipped = if o0["flags"]["read"] == true { "off" } else { "on" };
    let r = rpc.ok("object.set", json!({"ia": "1.1.1", "object": 0, "setting": "read", "value": flipped}));
    assert_eq!(r["stored"], true);
    let o0 = rpc.ok("device.get", json!({"ia": "1.1.1"}))["objects"][0].clone();
    assert_eq!(o0["flags"]["read"], flipped == "on");
    let r = rpc.ok("object.set", json!({"ia": "1.1.1", "object": 0, "setting": "read", "value": "default"}));
    assert_eq!(r["stored"], false);
    rpc.ok("link.remove", json!({"ia": "1.1.1", "object": 0, "ga": "0/0/11"}));
}

/// A download and a read-back over KNXnet/IP into knx-sim's BE-02001.02.
#[test]
fn download_and_readback() {
    use knx_sim::bus::{Bus, Log};
    use knx_sim::knxip::Description;
    use knx_sim::server::{Input, Server};

    let Some(p) = Project::new(true) else { return };
    let dev = knx_sim::profile::device(&p.0.join("vendor").join(KNXPROD), H2P, 0x1101).unwrap();
    let desc = Description { individual_address: 0x11FA, serial: [0; 6], mac: [0; 6], name: "t".into() };
    let mut server =
        Server::new("127.0.0.1:0".parse().unwrap(), desc, 0x11FB, Bus::new(vec![dev], Log::to_file(None))).unwrap();
    let addr = server.local_addr().to_string();
    let (tx, rx) = channel();
    let sim = std::thread::spawn(move || server.run(rx).unwrap());

    let mut rpc = Rpc::start(&p.0, Some(&addr));
    let started = rpc.ok("download.start", json!({"ia": "1.1.1"}));
    let total = started["total"].as_u64().unwrap();
    assert!(total > 2);
    assert_eq!(rpc.error_code("readback.start", json!({"ia": "1.1.1"})), "busy");
    let (events, end) = rpc.job(&started["job"], Duration::from_secs(60));
    assert_eq!(end["event"], "done", "{end}");
    let steps: Vec<u64> = events.iter().filter(|e| e["event"] == "progress").map(|e| e["step"].as_u64().unwrap()).collect();
    assert_eq!(steps.first(), Some(&1));
    // A step may report more than one line (a load and its state).
    assert!(steps.windows(2).all(|w| w[0] <= w[1]) && *steps.last().unwrap() <= total, "{steps:?}");
    assert!(events.iter().all(|e| e["total"] == total || e["event"] == "log"));

    let started = rpc.ok("readback.start", json!({"ia": "1.1.1"}));
    let (_, end) = rpc.job(&started["job"], Duration::from_secs(60));
    assert_eq!(end["event"], "done", "{end}");
    assert_eq!(end["result"]["matches"], true, "{end}");

    let r = rpc.ok("device_info.start", json!({"ia": "1.1.1"}));
    let (_, end) = rpc.job(&r["job"], Duration::from_secs(30));
    assert_eq!(end["result"]["mask"], "0705", "{end}");

    drop(rpc);
    tx.send(Input::Command("quit".into())).unwrap();
    sim.join().unwrap();
}
