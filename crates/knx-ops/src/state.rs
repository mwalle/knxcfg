//! What is loaded in the devices (`state/<ia>.yaml`, see
//! `docs/download-tracking.md`): the digests of a download, what a device
//! needs compared with them, and recording downloads, read-backs and
//! addresses.

use anyhow::Result;
use knx_core::{DeviceState, IndividualAddress};
use sha1::{Digest, Sha1};
use std::path::Path;
use std::process::Command;

use crate::download::Prepared;

/// The digests of what the project would download into a device now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub application: String,
    pub image: String,
    pub parameters: Option<String>,
    pub tables: String,
}

/// The first 16 hex digits of the SHA-1 of `data`, like the store's file
/// revisions.
fn digest(data: &[u8]) -> String {
    Sha1::digest(data).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The digests of a prepared download. The plans hold every octet a
/// download writes and nothing of the device's own address, so a device
/// keeps them when only its address changes.
pub fn fingerprint(p: &Prepared) -> Fingerprint {
    let image = &p.image;
    let mut tables = Vec::new();
    for t in [&image.address_table, &image.association_table, &image.group_object_table] {
        tables.extend_from_slice(&(t.bytes.len() as u32).to_be_bytes());
        tables.extend_from_slice(&t.bytes);
    }
    if let Some(f) = &image.filter_table {
        tables.extend_from_slice(&f.bytes);
    }
    Fingerprint {
        application: p.device.ap.id.clone(),
        image: digest(format!("{:?}", p.full_plan).as_bytes()),
        parameters: p.partial_plan.as_ref().map(|plan| digest(format!("{plan:?}").as_bytes())),
        tables: digest(&tables),
    }
}

/// Which download a device needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needed {
    Nothing,
    Partial,
    Full,
}

/// What a device needs compared with what is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub download: Needed,
    /// Why, for people: `never downloaded`, `application`, `parameters`,
    /// `tables`, `incomplete download`.
    pub reasons: Vec<String>,
    /// The device has its individual address (`prog-ia` is not due).
    pub address: bool,
}

impl Status {
    pub fn up_to_date(&self) -> bool {
        self.download == Needed::Nothing && self.address
    }
}

/// Compare what is loaded (`state`) with what the project would load (`now`).
pub fn compare(state: Option<&DeviceState>, now: &Fingerprint) -> Status {
    let full = |reason: &str, address: bool| Status {
        download: Needed::Full,
        reasons: vec![reason.to_string()],
        address,
    };
    let Some(s) = state else { return full("never downloaded", false) };
    if s.incomplete {
        return full("incomplete download", s.address);
    }
    if s.image.is_none() && s.parameters.is_none() && s.tables.is_none() {
        return full("application not loaded", s.address);
    }
    if s.application.as_deref() != Some(now.application.as_str()) {
        return full("application", s.address);
    }
    if s.image.as_deref() == Some(now.image.as_str()) {
        return Status { download: Needed::Nothing, reasons: vec![], address: s.address };
    }
    let mut reasons = Vec::new();
    if s.tables.as_deref() != Some(now.tables.as_str()) {
        reasons.push("tables".to_string());
    }
    let parameters = match &now.parameters {
        Some(p) => s.parameters.as_ref() != Some(p),
        // Without a partial download, a different image with the same
        // tables means different parameters.
        None => reasons.is_empty(),
    };
    if parameters {
        reasons.push("parameters".to_string());
    }
    if reasons.is_empty() {
        if s.image.is_none() {
            // After a partial download over the same tables: up to date.
            return Status { download: Needed::Nothing, reasons, address: s.address };
        }
        // Same tables and parameters, other octets: the knxprod or knxcfg's
        // encoding changed.
        reasons.push("application".to_string());
    }
    let download = if reasons == ["parameters"] && now.parameters.is_some() { Needed::Partial } else { Needed::Full };
    Status { download, reasons, address: s.address }
}

/// The current time in UTC, `2026-12-25T14:02:11Z`.
pub fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc(secs)
}

fn utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The project's git commit, and whether it has uncommitted changes outside
/// `state/`; `None` when it is no git repository.
pub fn git_commit(dir: &Path) -> Option<(String, bool)> {
    let out = Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--short", "HEAD"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let commit = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain", "--untracked-files=no", "--", ".", ":!state"])
        .output()
        .ok()?;
    Some((commit, !status.stdout.is_empty()))
}

fn by() -> String {
    format!("knxcfg {}", env!("CARGO_PKG_VERSION"))
}

/// A record made now by this knxcfg.
fn fresh(dir: &Path, ia: IndividualAddress, source: &str) -> DeviceState {
    let (commit, dirty) = match git_commit(dir) {
        Some((c, d)) => (Some(c), d),
        None => (None, false),
    };
    DeviceState { ia, source: source.into(), at: now(), by: by(), commit, dirty, ..Default::default() }
}

/// Record a download that ran to its end. `serial` is what the device said.
pub fn record_download(dir: &Path, p: &Prepared, serial: Option<String>) -> Result<()> {
    let ia = p.device.device_ref.ia;
    let fp = fingerprint(p);
    knx_store::state::update(dir, ia, |old| {
        let serial_number = serial.or_else(|| old.as_ref().and_then(|o| o.serial_number.clone()));
        let mut s = match p.kind {
            knx_prod::DownloadKind::Full => DeviceState {
                application: Some(fp.application.clone()),
                image: Some(fp.image.clone()),
                parameters: fp.parameters.clone(),
                tables: Some(fp.tables.clone()),
                ..fresh(dir, ia, "download")
            },
            knx_prod::DownloadKind::Partial => {
                let old = old.clone().unwrap_or_default();
                let same_rest = !old.incomplete
                    && old.application.as_deref() == Some(fp.application.as_str())
                    && old.tables.as_deref() == Some(fp.tables.as_str());
                DeviceState {
                    application: old.application.clone(),
                    // The rest of the device is what the project has only
                    // when its tables and application are.
                    image: same_rest.then(|| fp.image.clone()),
                    parameters: fp.parameters.clone(),
                    tables: old.tables.clone(),
                    incomplete: old.incomplete,
                    ..fresh(dir, ia, "partial-download")
                }
            }
        };
        // Reaching the device at its address means it has it.
        s.address = true;
        s.serial_number = serial_number;
        Ok(Some(s))
    })
}

/// Record that a download to `ia` stopped part way.
pub fn record_incomplete(dir: &Path, ia: IndividualAddress, serial: Option<String>) -> Result<()> {
    knx_store::state::update(dir, ia, |old| {
        let serial_number = serial.or_else(|| old.as_ref().and_then(|o| o.serial_number.clone()));
        Ok(Some(DeviceState { address: true, serial_number, incomplete: true, ..fresh(dir, ia, "download") }))
    })
}

/// Record a read-back that found the device as the project has it.
pub fn record_read_back(dir: &Path, p: &Prepared) -> Result<()> {
    let ia = p.device.device_ref.ia;
    let fp = fingerprint(p);
    knx_store::state::update(dir, ia, |old| {
        Ok(Some(DeviceState {
            address: true,
            serial_number: old.and_then(|o| o.serial_number),
            application: Some(fp.application),
            image: Some(fp.image),
            parameters: fp.parameters,
            tables: Some(fp.tables),
            ..fresh(dir, ia, "read-back")
        }))
    })
}

/// [`record_read_back`] with the project as it is in `dir` now.
pub fn record_read_back_now(dir: &Path, ia: IndividualAddress) -> Result<()> {
    let project = knx_store::read(dir)?.project;
    record_read_back(dir, &crate::download::prepare(dir, &project, ia, None, false)?)
}

/// Record that `prog-ia` gave a device the address `ia`. With the serial
/// number of another device than the one recorded, the record starts anew.
pub fn record_address(dir: &Path, ia: IndividualAddress, serial: Option<String>) -> Result<()> {
    knx_store::state::update(dir, ia, |old| {
        let same_device = match (&old, &serial) {
            (Some(o), Some(sn)) => o.serial_number.as_deref().map_or(true, |o| o.eq_ignore_ascii_case(sn)),
            (Some(_), None) => true,
            (None, _) => false,
        };
        let mut s = match old {
            Some(o) if same_device => o,
            _ => fresh(dir, ia, "prog-ia"),
        };
        s.address = true;
        if serial.is_some() {
            s.serial_number = serial;
        }
        Ok(Some(s))
    })
}

/// After `prog-ia`: record the address if the project in `dir` has the
/// device. `serial` is the one it was assigned by, normalized.
pub fn record_prog_ia(dir: &Path, ia: IndividualAddress, serial: Option<&str>) -> Result<bool> {
    let project = knx_store::read(dir)?.project;
    if project.device_ref(ia).is_none() {
        return Ok(false);
    }
    let serial = serial.map(crate::bus::parse_serial).transpose()?.map(|sn| knx_transport::mgmt::serial_string(&sn));
    record_address(dir, ia, serial)?;
    Ok(true)
}

/// The serial number a download to `ia` expects: the recorded one, else the
/// project's.
pub fn expected_serial(dir: &Path, project: &knx_core::Project, ia: IndividualAddress) -> Result<Option<String>> {
    let recorded = knx_store::state::read(dir, ia)?.and_then(|s| s.serial_number);
    Ok(recorded.or_else(|| project.device_ref(ia).and_then(|d| d.serial_number.clone())))
}

/// What ETS's flags say a device holds, with `fp` the digests of the
/// imported configuration: ETS keeps its flags for what it last loaded and
/// clears them when the project changes, so a part it marks loaded is the
/// project's. `None` when ETS has loaded nothing and knows no address.
pub fn from_ets(e: &knx_proj::EtsLoaded, fp: &Fingerprint) -> Option<DeviceState> {
    if !e.application && !e.tables && !e.parameters && !e.address {
        return None;
    }
    let all = e.application && e.tables && e.parameters && e.medium;
    Some(DeviceState {
        ia: e.ia,
        source: "ets".into(),
        at: e.last_download.clone().unwrap_or_default(),
        by: "ETS".into(),
        address: e.address,
        serial_number: e.serial_number.clone(),
        application: e.application.then(|| fp.application.clone()),
        image: all.then(|| fp.image.clone()),
        parameters: (e.application && e.parameters).then(|| fp.parameters.clone()).flatten(),
        tables: (e.application && e.tables).then(|| fp.tables.clone()),
        ..Default::default()
    })
}

/// A device's status in [`project_status`].
#[derive(Debug, Clone)]
pub struct DeviceStatus {
    pub ia: IndividualAddress,
    pub name: String,
    pub state: Option<DeviceState>,
    /// What it needs, or why that cannot be said (no download can be built).
    pub status: std::result::Result<Status, String>,
}

/// The status of every device with an application program, by address.
pub fn project_status(dir: &Path, project: &knx_core::Project) -> Result<Vec<DeviceStatus>> {
    let states = knx_store::state::read_all(dir)?;
    let mut out = Vec::new();
    for d in project.topology.iter().flat_map(|a| &a.lines).flat_map(|l| &l.devices) {
        if !knx_core::has_application(&d.hardware) {
            continue;
        }
        let state = states.get(&d.ia).cloned();
        let status = crate::download::prepare(dir, project, d.ia, None, false)
            .map(|p| compare(state.as_ref(), &fingerprint(&p)))
            .map_err(|e| format!("{e:#}"));
        out.push(DeviceStatus { ia: d.ia, name: d.name.clone(), state, status });
    }
    out.sort_by_key(|d| d.ia);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(image: &str, parameters: Option<&str>, tables: &str) -> Fingerprint {
        Fingerprint {
            application: "M-0083_A-1".into(),
            image: image.into(),
            parameters: parameters.map(Into::into),
            tables: tables.into(),
        }
    }

    fn loaded(image: Option<&str>, parameters: Option<&str>, tables: &str) -> DeviceState {
        DeviceState {
            application: Some("M-0083_A-1".into()),
            image: image.map(Into::into),
            parameters: parameters.map(Into::into),
            tables: Some(tables.into()),
            address: true,
            ..Default::default()
        }
    }

    #[test]
    fn what_a_device_needs() {
        let s = loaded(Some("i1"), Some("p1"), "t1");
        assert!(compare(Some(&s), &fp("i1", Some("p1"), "t1")).up_to_date());
        let c = compare(Some(&s), &fp("i2", Some("p2"), "t1"));
        assert_eq!((c.download, c.reasons.as_slice()), (Needed::Partial, &["parameters".to_string()][..]));
        let c = compare(Some(&s), &fp("i2", Some("p1"), "t2"));
        assert_eq!((c.download, c.reasons.as_slice()), (Needed::Full, &["tables".to_string()][..]));
        let c = compare(Some(&s), &fp("i2", Some("p1"), "t1"));
        assert_eq!(c.reasons, ["application"]);
        // No partial download: other parameters need a full one.
        let s = loaded(Some("i1"), None, "t1");
        let c = compare(Some(&s), &fp("i2", None, "t1"));
        assert_eq!((c.download, c.reasons.as_slice()), (Needed::Full, &["parameters".to_string()][..]));
        // A partial download over the same tables.
        let s = loaded(None, Some("p2"), "t1");
        assert!(compare(Some(&s), &fp("i2", Some("p2"), "t1")).up_to_date());
        let c = compare(None, &fp("i1", None, "t1"));
        assert_eq!((c.download, c.address), (Needed::Full, false));
        let mut s = loaded(Some("i1"), None, "t1");
        s.application = Some("M-0083_A-2".into());
        assert_eq!(compare(Some(&s), &fp("i1", None, "t1")).reasons, ["application"]);
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_798_207_331), "2026-12-25T14:02:11Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    }
}
