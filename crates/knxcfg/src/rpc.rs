//! `knxcfg rpc`: JSON lines on stdin/stdout (`docs/rpc.md`).

use anyhow::Result;
use knx_core::Priority;
use knx_ops::device::{parse_ia, OpenDevice};
use knx_ops::project::{self, DeviceChange, GroupChange, Store};
use knx_ops::{bus, download, products, readback};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Changes when a method changes incompatibly.
const PROTOCOL: u32 = 1;

pub fn run(dir: PathBuf, interface: Option<PathBuf>) -> Result<()> {
    // Fail early, as a CLI command would, when this is no project.
    knx_store::read(&dir)?;
    let out = Out::default();
    let server = Server {
        dir: dir.clone(),
        interface,
        out: out.clone(),
        job: Arc::new(Mutex::new(None)),
        next_job: 1,
        readbacks: Arc::new(Mutex::new(HashMap::new())),
    };
    watch(dir, out.clone());

    let stdin = std::io::stdin();
    let mut server = server;
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Object(req)) => {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
                let params = Params(req.get("params").cloned().unwrap_or(Value::Object(Map::new())));
                match server.call(&method, &params) {
                    Ok(result) => json!({"id": id, "result": result}),
                    Err(e) => json!({"id": id, "error": e.to_json()}),
                }
            }
            _ => json!({"id": null, "error": RpcError::new("parse_error", "expected a JSON object per line").to_json()}),
        };
        out.send(&response);
    }
    Ok(())
}

/// stdout, shared by the request loop, jobs and the file watcher.
#[derive(Clone, Default)]
struct Out(Arc<Mutex<()>>);

impl Out {
    fn send(&self, v: &Value) {
        let _guard = self.0.lock().unwrap();
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{v}");
        let _ = stdout.flush();
    }
}

#[derive(Debug)]
struct RpcError {
    code: &'static str,
    message: String,
}

impl RpcError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        RpcError { code, message: message.into() }
    }

    fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message})
    }
}

impl From<anyhow::Error> for RpcError {
    fn from(e: anyhow::Error) -> Self {
        let code = if e.downcast_ref::<knx_store::Conflict>().is_some() {
            "conflict"
        } else if e.downcast_ref::<download::Cancelled>().is_some() {
            "cancelled"
        } else {
            "failed"
        };
        RpcError::new(code, format!("{e:#}"))
    }
}

type RpcResult = std::result::Result<Value, RpcError>;

struct Params(Value);

impl Params {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|v| !v.is_null())
    }

    fn str(&self, key: &str) -> std::result::Result<&str, RpcError> {
        self.opt_str(key)?.ok_or_else(|| RpcError::new("invalid_params", format!("{key} is missing")))
    }

    fn opt_str(&self, key: &str) -> std::result::Result<Option<&str>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            Some(_) => Err(RpcError::new("invalid_params", format!("{key} must be a string"))),
        }
    }

    fn opt_string(&self, key: &str) -> std::result::Result<Option<String>, RpcError> {
        Ok(self.opt_str(key)?.map(str::to_string))
    }

    fn opt_bool(&self, key: &str) -> std::result::Result<Option<bool>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(RpcError::new("invalid_params", format!("{key} must be true or false"))),
        }
    }

    fn u64(&self, key: &str) -> std::result::Result<u64, RpcError> {
        self.opt_u64(key)?.ok_or_else(|| RpcError::new("invalid_params", format!("{key} is missing")))
    }

    fn opt_u64(&self, key: &str) -> std::result::Result<Option<u64>, RpcError> {
        match self.get(key) {
            None => Ok(None),
            Some(v) => v
                .as_u64()
                .map(Some)
                .ok_or_else(|| RpcError::new("invalid_params", format!("{key} must be a whole number"))),
        }
    }

    fn u16(&self, key: &str) -> std::result::Result<u16, RpcError> {
        u16::try_from(self.u64(key)?).map_err(|_| RpcError::new("invalid_params", format!("{key} is too large")))
    }
}

struct Job {
    id: u64,
    cancel: Arc<AtomicBool>,
}

struct Server {
    dir: PathBuf,
    interface: Option<PathBuf>,
    out: Out,
    job: Arc<Mutex<Option<Job>>>,
    next_job: u64,
    /// What finished read-back jobs read, for `readback.save`.
    readbacks: Arc<Mutex<HashMap<u64, knx_core::DeviceInstance>>>,
}

impl Server {
    fn call(&mut self, method: &str, p: &Params) -> RpcResult {
        match method {
            "hello" => self.hello(),
            "project.get" => self.project_get(),
            "device.get" => self.device_get(p),
            "catalog.list" => self.catalog_list(),

            "group.add" => {
                let store = self.store(p, "groups.yaml")?;
                let ga = project::add_group(&store, p.str("ga")?, p.opt_str("name")?, p.opt_str("dpt")?)?;
                self.changed(json!({"ga": ga.to_string()}), vec![])
            }
            "group.update" => {
                let store = self.store(p, "groups.yaml")?;
                let change = GroupChange {
                    name: p.opt_string("name")?,
                    dpt: p.opt_string("dpt")?,
                    unfiltered: p.opt_bool("unfiltered")?,
                    description: p.opt_string("description")?,
                    comment: p.opt_string("comment")?,
                };
                let ga = project::update_group(&store, p.str("ga")?, &change)?;
                self.changed(json!({"ga": ga.to_string()}), vec![])
            }
            "group.remove" => {
                let store = self.store(p, "groups.yaml")?;
                let (ga, links) = project::remove_group(&store, p.str("ga")?, p.opt_bool("force")?.unwrap_or(false))?;
                self.changed(json!({"ga": ga.to_string(), "removed_links": links}), vec![])
            }
            "device.add" => {
                let store = self.store(p, "topology.yaml")?;
                let h2p = p.str("h2p")?;
                let file = products::resolve(h2p, Some(&self.dir), None, None)?;
                let (ia, product) = project::add_device(&store, &file, h2p, p.str("ia")?, p.opt_str("name")?)?;
                self.changed(json!({"ia": ia.to_string(), "product": product}), vec![])
            }
            "device.remove" => {
                let store = self.store(p, "topology.yaml")?;
                let key = project::remove_device(&store, p.str("ia")?)?;
                self.changed(json!({"ia": key.to_string()}), vec![])
            }
            "device.assign" => {
                let store = self.store(p, "topology.yaml")?;
                let ia = project::assign_address(&store, p.str("ia")?, p.str("to")?)?;
                self.changed(json!({"ia": ia.to_string()}), vec![])
            }
            "device.update" => {
                let store = self.store(p, "topology.yaml")?;
                let change = DeviceChange {
                    name: p.opt_string("name")?,
                    description: p.opt_string("description")?,
                    comment: p.opt_string("comment")?,
                };
                let ia = project::update_device(&store, p.str("ia")?, &change)?;
                self.changed(json!({"ia": ia.to_string()}), vec![])
            }
            "device.set" => {
                let ia = p.str("ia")?;
                let store = self.device_store(p, ia)?;
                let values = match p.get("values") {
                    Some(Value::Object(m)) => m
                        .iter()
                        .map(|(k, v)| match v {
                            Value::String(s) => Ok((k.clone(), s.clone())),
                            Value::Number(n) => Ok((k.clone(), n.to_string())),
                            Value::Bool(b) => Ok((k.clone(), if *b { "1" } else { "0" }.to_string())),
                            _ => Err(RpcError::new("invalid_params", format!("value of {k} must be a string"))),
                        })
                        .collect::<std::result::Result<Vec<_>, _>>()?,
                    _ => return Err(RpcError::new("invalid_params", "values must be an object")),
                };
                let (ia, set, warnings) = project::set_parameters(&store, ia, &values, None)?;
                let set: Vec<Value> = set
                    .iter()
                    .map(|s| json!({"param": s.param, "value": s.value, "is_default": s.is_default}))
                    .collect();
                self.changed(json!({"ia": ia.to_string(), "set": set}), warnings.0)
            }
            "link.add" => {
                let ia = p.str("ia")?;
                let store = self.device_store(p, ia)?;
                let send = p.opt_bool("send")?.unwrap_or(false);
                let (_, _, warnings) = project::link(&store, ia, p.u16("object")?, p.str("ga")?, send, None)?;
                self.changed(json!({}), warnings.0)
            }
            "link.remove" => {
                let ia = p.str("ia")?;
                let store = self.device_store(p, ia)?;
                project::unlink(&store, ia, p.u16("object")?, p.str("ga")?)?;
                self.changed(json!({}), vec![])
            }
            "object.set" => {
                let ia = p.str("ia")?;
                let store = self.device_store(p, ia)?;
                let (_, stored, warnings) =
                    project::set_object(&store, ia, p.u16("object")?, p.str("setting")?, p.str("value")?, None)?;
                self.changed(json!({"stored": stored}), warnings.0)
            }
            "object.texts" => {
                let ia = p.str("ia")?;
                let store = self.device_store(p, ia)?;
                project::set_object_texts(
                    &store,
                    ia,
                    p.u16("object")?,
                    p.opt_str("text")?,
                    p.opt_str("function_text")?,
                    p.opt_str("dpt")?,
                )?;
                self.changed(json!({}), vec![])
            }

            "download.start" => self.download_start(p),
            "state.get" => self.state_get(),
            "readback.start" => self.readback_start(p),
            "readback.save" => self.readback_save(p),
            "device_info.start" => {
                let ia = parse_ia(p.str("ia")?)?;
                let interface = self.interface(p)?;
                self.start_job(0, move |_, _| {
                    let mut t = bus::open(interface.as_deref())?;
                    let mask = bus::device_info(&mut *t, ia)?;
                    Ok(json!({"ia": ia.to_string(), "mask": format!("{mask:04X}")}))
                })
            }
            "go_read.start" => {
                let ia = parse_ia(p.str("ia")?)?;
                let object = p.u16("object")?;
                let interface = self.interface(p)?;
                self.start_job(0, move |_, _| {
                    let mut t = bus::open(interface.as_deref())?;
                    let r = bus::go_read(&mut *t, ia, object)?;
                    let config = match r.config {
                        Ok(c) => c,
                        Err(e) => e,
                    };
                    Ok(json!({"ia": ia.to_string(), "object": object, "value": r.value, "status": r.status, "config": config}))
                })
            }
            "prog_ia.start" => {
                let ia = parse_ia(p.str("ia")?)?;
                let serial = p.opt_string("serial")?;
                if let Some(sn) = &serial {
                    bus::parse_serial(sn)?;
                }
                let wait = Duration::from_secs(p.opt_u64("wait")?.unwrap_or(60));
                let interface = self.interface(p)?;
                let dir = self.dir.clone();
                self.start_job(0, move |_, report| {
                    let mut t = bus::open(interface.as_deref())?;
                    let summary = bus::prog_ia(&mut *t, ia, serial.as_deref(), wait, &mut |m| report.log(m))?;
                    knx_ops::state::record_prog_ia(&dir, ia, serial.as_deref())?;
                    Ok(json!({"ia": ia.to_string(), "summary": summary}))
                })
            }
            "job.cancel" => {
                let id = p.u64("job")?;
                match &*self.job.lock().unwrap() {
                    Some(job) if job.id == id => job.cancel.store(true, Ordering::Relaxed),
                    _ => return Err(RpcError::new("failed", format!("job {id} is not running"))),
                }
                Ok(json!({}))
            }
            "" => Err(RpcError::new("invalid_params", "method is missing")),
            _ => Err(RpcError::new("unknown_method", format!("unknown method {method:?}"))),
        }
    }

    // --- queries -----------------------------------------------------------

    fn hello(&self) -> RpcResult {
        let snapshot = knx_store::read(&self.dir)?;
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": PROTOCOL,
            "project": self.dir.display().to_string(),
            "name": snapshot.project.meta.name,
            "rev": snapshot.rev(),
        }))
    }

    fn project_get(&self) -> RpcResult {
        let snapshot = knx_store::read(&self.dir)?;
        let p = &snapshot.project;
        let groups: Vec<Value> = p
            .groups
            .iter()
            .map(|g| {
                let links: Vec<Value> = p
                    .devices
                    .iter()
                    .flat_map(|d| {
                        sending(&d.links)
                            .into_iter()
                            .filter(|(l, _)| l.ga == g.ga)
                            .map(move |(l, send)| json!({"ia": d.ia.to_string(), "object": l.object_number, "send": send}))
                    })
                    .collect();
                json!({
                    "ga": g.ga.to_string(),
                    "name": g.name,
                    "dpt": g.dpt,
                    "unfiltered": g.unfiltered,
                    "description": g.description,
                    "comment": g.comment,
                    "links": links,
                })
            })
            .collect();
        let mut topology = Vec::new();
        let mut devices = Vec::new();
        for area in &p.topology {
            for line in &area.lines {
                topology.push(json!({
                    "area": area.number,
                    "area_name": area.name,
                    "line": line.number,
                    "name": line.name,
                    "medium": line.medium,
                    "devices": line.devices.iter().map(|d| d.ia.to_string()).collect::<Vec<_>>(),
                }));
                for d in &line.devices {
                    let links = p.devices.iter().find(|i| i.ia == d.ia).map_or(0, |i| i.links.len());
                    devices.push(json!({
                        "ia": d.ia.to_string(),
                        "name": d.name,
                        "hardware": d.hardware,
                        "application": knx_core::has_application(&d.hardware),
                        "description": d.description,
                        "comment": d.comment,
                        "links": links,
                    }));
                }
            }
        }
        Ok(json!({
            "rev": snapshot.rev(),
            "revs": snapshot.revs,
            "name": p.meta.name,
            "groups": groups,
            "ranges": serde_json::to_value(&p.group_ranges).map_err(anyhow::Error::from)?,
            "topology": topology,
            "devices": devices,
            "unassigned": serde_json::to_value(&p.unassigned).map_err(anyhow::Error::from)?,
        }))
    }

    fn device_get(&self, p: &Params) -> RpcResult {
        let ia = parse_ia(p.str("ia")?)?;
        let snapshot = knx_store::read(&self.dir)?;
        let device = OpenDevice::open(&self.dir, &snapshot.project, ia, None)?;
        let ap = &device.ap;
        let values = device.values();
        let lang = match p.opt_str("lang")? {
            Some(l) => l.to_string(),
            None if ap.default_language.is_empty() => "en-US".to_string(),
            None => ap.default_language.clone(),
        };
        let ev = knx_prod::Evaluation::new(ap, &values);
        let pages: Vec<Value> = knx_form::evaluate_with(&ev, &lang).iter().map(page_json).collect();
        let objects = objects_json(&device, &values);
        let file = knx_store::device_file(ia);
        Ok(json!({
            "ia": ia.to_string(),
            "name": device.device_ref.name,
            "hardware": device.device_ref.hardware,
            "product": device.product_name(),
            "application": ap.name,
            "rev": snapshot.revs.get(&file).cloned().unwrap_or_default(),
            "pages": pages,
            "objects": objects,
        }))
    }

    fn catalog_list(&self) -> RpcResult {
        let mut out = Vec::new();
        for (store, dir) in [("vendor", products::vendor_dir(&self.dir)), ("store", products::global_store_dir())] {
            for f in products::knxprod_files(&dir)? {
                let kp = products::open(&f)?;
                let shown = f.strip_prefix(&self.dir).map(Path::to_path_buf).unwrap_or_else(|_| f.clone());
                for prod in &kp.products {
                    let Some(h2p) = &prod.hardware2program_ref_id else { continue };
                    out.push(json!({
                        "h2p": h2p,
                        "name": prod.name,
                        "order_number": prod.number,
                        "manufacturer": kp.manufacturer_id,
                        "knxprod": shown.display().to_string(),
                        "store": store,
                    }));
                }
            }
        }
        Ok(json!({"products": out}))
    }

    // --- changes -----------------------------------------------------------

    /// The store for a change about `file`, checked against `rev` if given.
    fn store(&self, p: &Params, file: &str) -> std::result::Result<Store, RpcError> {
        let store = Store::new(&self.dir);
        Ok(match p.opt_str("rev")? {
            Some(rev) => store.expecting(knx_store::Revs::from([(file.to_string(), rev.to_string())])),
            None => store,
        })
    }

    fn device_store(&self, p: &Params, ia: &str) -> std::result::Result<Store, RpcError> {
        self.store(p, &knx_store::device_file(parse_ia(ia)?))
    }

    fn changed(&self, mut result: Value, warnings: Vec<String>) -> RpcResult {
        let rev = knx_store::read(&self.dir)?.rev();
        result["rev"] = json!(rev);
        result["warnings"] = json!(warnings);
        Ok(result)
    }

    // --- jobs --------------------------------------------------------------

    fn interface(&self, p: &Params) -> std::result::Result<Option<PathBuf>, RpcError> {
        Ok(p.opt_str("interface")?.map(PathBuf::from).or_else(|| self.interface.clone()))
    }

    /// Run `work` in a thread as the one job of this process.
    fn start_job(
        &mut self,
        total: usize,
        work: impl FnOnce(&AtomicBool, &Reporter) -> Result<Value> + Send + 'static,
    ) -> RpcResult {
        let mut slot = self.job.lock().unwrap();
        if let Some(job) = &*slot {
            return Err(RpcError::new("busy", format!("job {} is still running", job.id)));
        }
        let id = self.next_job;
        self.next_job += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        *slot = Some(Job { id, cancel: cancel.clone() });
        drop(slot);

        let reporter = Reporter { job: id, total, out: self.out.clone() };
        let job = self.job.clone();
        std::thread::spawn(move || {
            let result = work(&cancel, &reporter);
            // Free the slot before the last event, so a client may start
            // the next job as soon as it sees it.
            *job.lock().unwrap() = None;
            let event = match result {
                Ok(_) if cancel.load(Ordering::Relaxed) => {
                    json!({"event": "failed", "job": id, "error": RpcError::new("cancelled", "cancelled").to_json()})
                }
                Ok(result) => json!({"event": "done", "job": id, "result": result}),
                Err(e) => json!({"event": "failed", "job": id, "error": RpcError::from(e).to_json()}),
            };
            reporter.out.send(&event);
        });
        Ok(json!({"job": id, "total": total}))
    }

    fn download_start(&mut self, p: &Params) -> RpcResult {
        let ia = parse_ia(p.str("ia")?)?;
        let partial = p.opt_bool("partial")?.unwrap_or(false);
        let force = p.opt_bool("force")?.unwrap_or(false);
        let interface = self.interface(p)?;
        let snapshot = knx_store::read(&self.dir)?;
        let prepared = download::prepare(&self.dir, &snapshot.project, ia, None, partial)?;
        if !prepared.inconsistencies.is_empty() {
            return Err(RpcError::new(
                "failed",
                format!(
                    "not sent: the image does not decode to the configuration:\n{}",
                    prepared.inconsistencies.join("\n")
                ),
            ));
        }
        prepared.device.mask()?;
        let check = download::SerialCheck { expected: knx_ops::state::expected_serial(&self.dir, &snapshot.project, ia)?, force };
        let total = prepared.steps();
        let dir = self.dir.clone();
        self.start_job(total, move |cancel, report| {
            let mut t = bus::open(interface.as_deref())?;
            download::send_and_record(&dir, &mut *t, &prepared, &check, &mut |n, text| report.step(n, text), cancel)?;
            Ok(json!({"ia": ia.to_string()}))
        })
    }

    fn readback_start(&mut self, p: &Params) -> RpcResult {
        let ia = parse_ia(p.str("ia")?)?;
        let interface = self.interface(p)?;
        let dir = self.dir.clone();
        let readbacks = self.readbacks.clone();
        let id = self.next_job;
        self.start_job(0, move |_, report| {
            let snapshot = knx_store::read(&dir)?;
            let read = readback::read_device(
                &mut || bus::open(interface.as_deref()),
                &dir,
                &snapshot.project,
                ia,
                None,
                &mut |l| report.log(l),
            )?;
            if read.matches() {
                knx_ops::state::record_read_back_now(&dir, ia)?;
            }
            let result = json!({
                "ia": ia.to_string(),
                "matches": read.matches(),
                "diff": read.diff(),
                "warnings": read.warnings,
                "without_memory": read.without_memory,
            });
            readbacks.lock().unwrap().insert(id, read.device);
            Ok(result)
        })
    }

    /// What every device needs (`knxcfg status`).
    fn state_get(&self) -> RpcResult {
        let project = knx_store::read(&self.dir)?.project;
        let devices: Vec<Value> = knx_ops::state::project_status(&self.dir, &project)?
            .iter()
            .map(|d| {
                let mut v = json!({"ia": d.ia.to_string(), "name": d.name});
                match &d.status {
                    Ok(s) => {
                        v["download"] = json!(match s.download {
                            knx_ops::state::Needed::Nothing => "none",
                            knx_ops::state::Needed::Partial => "partial",
                            knx_ops::state::Needed::Full => "full",
                        });
                        v["reasons"] = json!(s.reasons);
                        v["address"] = json!(s.address);
                        v["up_to_date"] = json!(s.up_to_date());
                    }
                    Err(e) => v["error"] = json!(e),
                }
                if let Some(s) = &d.state {
                    v["state"] = serde_json::to_value(s).unwrap_or(Value::Null);
                }
                v
            })
            .collect();
        Ok(json!({"devices": devices}))
    }

    fn readback_save(&self, p: &Params) -> RpcResult {
        let id = p.u64("job")?;
        let device = self
            .readbacks
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| RpcError::new("failed", format!("job {id} read no device")))?;
        let store = self.store(p, &knx_store::device_file(device.ia))?;
        let ia = device.ia;
        project::replace_device(&store, device)?;
        knx_ops::state::record_read_back_now(&self.dir, ia)?;
        self.readbacks.lock().unwrap().remove(&id);
        self.changed(json!({}), vec![])
    }
}

/// Sends a job's events.
struct Reporter {
    job: u64,
    total: usize,
    out: Out,
}

impl Reporter {
    fn step(&self, step: usize, text: &str) {
        if step == 0 {
            return self.log(text);
        }
        self.out.send(&json!({"event": "progress", "job": self.job, "step": step, "total": self.total, "text": text}));
    }

    fn log(&self, text: &str) {
        self.out.send(&json!({"event": "log", "job": self.job, "text": text}));
    }
}

// --- views -----------------------------------------------------------------

fn page_json(page: &knx_form::FormPage) -> Value {
    let option = |o: &knx_form::EnumOption| json!({"value": o.value, "label": o.label});
    let sections: Vec<Value> = page
        .sections
        .iter()
        .map(|s| {
            let fields: Vec<Value> = s
                .fields
                .iter()
                .map(|f| {
                    let mut v = json!({"id": f.id, "label": f.label, "value": f.value, "enabled": f.enabled});
                    match &f.kind {
                        knx_form::FieldKind::Checkbox { off, on } => {
                            v["kind"] = json!("checkbox");
                            v["off"] = option(off);
                            v["on"] = option(on);
                        }
                        knx_form::FieldKind::Enum { options } => {
                            v["kind"] = json!("enum");
                            v["options"] = options.iter().map(option).collect();
                        }
                        knx_form::FieldKind::Number { min, max, unit } => {
                            v["kind"] = json!("number");
                            v["min"] = json!(min);
                            v["max"] = json!(max);
                            v["unit"] = json!(unit);
                        }
                        knx_form::FieldKind::Text => v["kind"] = json!("text"),
                    }
                    v
                })
                .collect();
            json!({"title": s.title, "fields": fields})
        })
        .collect();
    json!({"title": page.title, "sections": sections})
}

/// The links with whether the object sends on them: on the one marked, or
/// else on its first (lowest) address (see `Project::sort`).
fn sending(links: &[knx_core::GroupObjectLink]) -> Vec<(&knx_core::GroupObjectLink, bool)> {
    links
        .iter()
        .map(|l| {
            let same: Vec<_> = links.iter().filter(|o| o.object_number == l.object_number).collect();
            let send = if same.iter().any(|o| o.send) {
                l.send
            } else {
                same.iter().map(|o| o.ga).min() == Some(l.ga)
            };
            (l, send)
        })
        .collect()
}

fn priority_name(bits: Option<u8>) -> &'static str {
    let bits = bits.or(knx_prod::tables::priority_bits("Low"));
    [Priority::Low, Priority::High, Priority::Alert]
        .into_iter()
        .find(|p| knx_prod::tables::priority_bits(p.ets_name()) == bits)
        .map_or("low", |p| match p {
            Priority::Low => "low",
            Priority::High => "high",
            Priority::Alert => "alert",
        })
}

fn objects_json(device: &OpenDevice, values: &HashMap<String, String>) -> Vec<Value> {
    let active = knx_prod::tables::active_group_objects(&device.ap, values);
    let inst = &device.instance;
    let mut numbers: Vec<(u16, knx_prod::tables::GroupObject, bool)> =
        active.into_iter().map(|(n, o)| (n, o, true)).collect();
    // Inactive objects with links, so the links can be seen and removed.
    for (n, o) in knx_prod::tables::group_objects(&device.ap) {
        if !numbers.iter().any(|(m, _, _)| *m == n) && inst.links.iter().any(|l| l.object_number == n) {
            numbers.push((n, o, false));
        }
    }
    numbers.sort_by_key(|(n, _, _)| *n);
    numbers
        .into_iter()
        .map(|(n, o, active)| {
            let s = inst.objects.iter().find(|s| s.object_number == n);
            let f = o.flags;
            let flag = |set: Option<Option<bool>>, product: bool| set.flatten().unwrap_or(product);
            let priority = match s.and_then(|s| s.priority) {
                Some(p) => p.ets_name().to_ascii_lowercase(),
                None => priority_name(o.priority).to_string(),
            };
            let links: Vec<Value> = sending(&inst.links)
                .into_iter()
                .filter(|(l, _)| l.object_number == n)
                .map(|(l, send)| json!({"ga": l.ga.to_string(), "send": send}))
                .collect();
            json!({
                "number": n,
                "text": s.and_then(|s| s.text.clone()).unwrap_or(o.text.clone()),
                "function_text": s.and_then(|s| s.function_text.clone()).unwrap_or(o.function_text.clone()),
                "dpt": s.and_then(|s| s.dpt.clone()).unwrap_or(o.datapoint_type.clone()),
                "size": o.object_size,
                "active": active,
                "flags": {
                    "communication": flag(s.map(|s| s.communication), f.communicate),
                    "read": flag(s.map(|s| s.read), f.read),
                    "write": flag(s.map(|s| s.write), f.write),
                    "transmit": flag(s.map(|s| s.transmit), f.transmit),
                    "update": flag(s.map(|s| s.update), f.update),
                    "read_on_init": flag(s.map(|s| s.read_on_init), f.read_on_init),
                },
                "priority": priority,
                "links": links,
            })
        })
        .collect()
}

// --- file watcher ----------------------------------------------------------

/// Send `changed` when the project's files change on disk, checked once a
/// second by their sizes and modification times.
fn watch(dir: PathBuf, out: Out) {
    std::thread::spawn(move || {
        let mut seen = fingerprint(&dir);
        let mut rev = knx_store::read(&dir).map(|s| s.rev()).ok();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let now = fingerprint(&dir);
            if now == seen {
                continue;
            }
            seen = now;
            let Ok(new) = knx_store::read(&dir).map(|s| s.rev()) else { continue };
            if rev.as_deref() != Some(new.as_str()) {
                out.send(&json!({"event": "changed", "rev": new}));
                rev = Some(new);
            }
        }
    });
}

fn fingerprint(dir: &Path) -> Vec<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let mut files: Vec<PathBuf> = ["knx.yaml", "topology.yaml", "groups.yaml", "ranges.yaml", "locations.yaml"]
        .iter()
        .map(|f| dir.join(f))
        .collect();
    if let Ok(entries) = std::fs::read_dir(dir.join("devices")) {
        files.extend(entries.filter_map(|e| e.ok()).map(|e| e.path()));
    }
    files.sort();
    files
        .into_iter()
        .filter_map(|f| {
            let m = std::fs::metadata(&f).ok()?;
            Some((f, m.len(), m.modified().ok()))
        })
        .collect()
}
