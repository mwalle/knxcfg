//! Git-friendly YAML persistence for a KNX project directory.
//!
//! Layout (see `docs/plan.md` §6):
//!
//! ```text
//! project/
//! ├─ .knxcfg.lock      # flock target, never committed (see `lock`)
//! ├─ knx.yaml          # ProjectMeta
//! ├─ topology.yaml     # Vec<Area>
//! ├─ groups.yaml       # Vec<GroupAddressEntry>
//! ├─ ranges.yaml       # Vec<GroupRange> (only if there are any)
//! ├─ locations.yaml    # Vec<Space> (only if there are any)
//! └─ devices/
//!    └─ <ia>.yaml      # DeviceInstance
//! ```
//!
//! All files are written in a canonical order so that identical projects
//! produce byte-identical files (clean git diffs).
//!
//! Every access goes through [`read`] (shared lock, consistent snapshot) or
//! [`modify`] (exclusive lock held from loading to saving). A change writes
//! only the files whose content differs, each through a temporary file and
//! a rename. Each file has a revision, the hash of its content, so a caller
//! that showed an older state can ask [`modify_checked`] to refuse a change
//! based on it.

use anyhow::{bail, Context, Result};
use knx_core::{Area, DeviceInstance, GroupAddressEntry, GroupRange, Project, ProjectMeta, Space, UnassignedDevice};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

mod lock;
pub mod state;
mod write;

pub use lock::LOCK_FILE;
use lock::{Mode, ProjectLock};

const META_FILE: &str = "knx.yaml";
const TOPOLOGY_FILE: &str = "topology.yaml";
const GROUPS_FILE: &str = "groups.yaml";
const RANGES_FILE: &str = "ranges.yaml";
const LOCATIONS_FILE: &str = "locations.yaml";
const UNASSIGNED_FILE: &str = "unassigned.yaml";
const DEVICES_DIR: &str = "devices";

/// The revision of each project file, by path relative to the project
/// (`groups.yaml`, `devices/1.1.5.yaml`): the first 16 hex digits of the
/// SHA-1 of its content. A file that does not exist has no entry.
pub type Revs = BTreeMap<String, String>;

/// A project as read under the lock, with the revisions of its files.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub project: Project,
    pub revs: Revs,
}

impl Snapshot {
    /// One revision for the whole project, changing when any file does.
    pub fn rev(&self) -> String {
        project_rev(&self.revs)
    }
}

/// A change refused by [`modify_checked`] because a file is no longer what
/// the caller saw. Reaches the caller inside the `anyhow::Error`
/// (`err.downcast_ref::<Conflict>()`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The file that changed, relative to the project.
    pub file: String,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} changed since it was read; reload and try again", self.file)
    }
}

impl std::error::Error for Conflict {}

/// The relative path of a device's file.
pub fn device_file(ia: knx_core::IndividualAddress) -> String {
    format!("{DEVICES_DIR}/{ia}.yaml")
}

/// The revision of a whole project, from its files' revisions.
pub fn project_rev(revs: &Revs) -> String {
    let mut h = Sha1::new();
    for (path, rev) in revs {
        h.update(path.as_bytes());
        h.update(b"\0");
        h.update(rev.as_bytes());
        h.update(b"\n");
    }
    hex16(&h.finalize())
}

/// Read a project under a shared lock.
pub fn read(dir: &Path) -> Result<Snapshot> {
    let _lock = ProjectLock::acquire(dir, Mode::Shared)?;
    let files = read_files(dir)?;
    Ok(Snapshot { project: parse(dir, &files)?, revs: revs_of(&files) })
}

/// Load, change and save a project under an exclusive lock. `change` gets
/// the project as it is on disk now; when it returns `Ok`, the files whose
/// content differs are written (and those no longer needed removed), when
/// it fails nothing is written. Returns what `change` returned.
pub fn modify<T>(dir: &Path, change: impl FnOnce(&mut Project) -> Result<T>) -> Result<T> {
    modify_checked(dir, &Revs::new(), change).map(|(value, _)| value)
}

/// [`modify`], refused with a [`Conflict`] when one of the files in
/// `expected` does not have that revision any more (an empty revision:
/// the file must not exist). Returns `change`'s result and the revisions
/// after the change.
pub fn modify_checked<T>(
    dir: &Path,
    expected: &Revs,
    change: impl FnOnce(&mut Project) -> Result<T>,
) -> Result<(T, Revs)> {
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    let files = read_files(dir)?;
    let revs = revs_of(&files);
    for (file, rev) in expected {
        if revs.get(file).map(String::as_str).unwrap_or("") != rev {
            return Err(Conflict { file: file.clone() }.into());
        }
    }
    let mut project = parse(dir, &files)?;
    let value = change(&mut project)?;
    let rendered = render(&project)?;
    store(dir, &files, &rendered)?;
    let after = rendered.iter().map(|(p, text)| (p.clone(), rev_of(text.as_bytes()))).collect();
    Ok((value, after))
}

/// Create a project in `dir` (made if needed): its files, and a
/// `.gitignore` that keeps the lock file out of git.
/// `.gitattributes` of a new project: knxprod files are ZIP archives that git
/// must neither convert nor merge; `git diff` shows them as text once
/// `diff.knxprod.textconv` is set to `knxcfg knxprod-text`.
pub const GITATTRIBUTES: &str = "*.knxprod -text -merge diff=knxprod\n";

pub fn init(dir: &Path, project: &Project) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    if dir.join(META_FILE).exists() {
        bail!("{} already holds a project", dir.display());
    }
    let gitignore = dir.join(".gitignore");
    if !gitignore.exists() {
        write::write_if_changed(&gitignore, &format!("{LOCK_FILE}\n"), None)?;
    }
    let gitattributes = dir.join(".gitattributes");
    if !gitattributes.exists() {
        write::write_if_changed(&gitattributes, GITATTRIBUTES, None)?;
    }
    store(dir, &BTreeMap::new(), &render(project)?)?;
    Ok(())
}

/// The project files on disk, by relative path.
type Files = BTreeMap<String, Vec<u8>>;

fn read_files(dir: &Path) -> Result<Files> {
    let mut files = Files::new();
    for name in [META_FILE, TOPOLOGY_FILE, GROUPS_FILE, RANGES_FILE, LOCATIONS_FILE, UNASSIGNED_FILE] {
        let path = dir.join(name);
        match fs::read(&path) {
            Ok(data) => {
                files.insert(name.to_string(), data);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
    let devices_dir = dir.join(DEVICES_DIR);
    if devices_dir.is_dir() {
        for entry in fs::read_dir(&devices_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            files.insert(format!("{DEVICES_DIR}/{name}"), data);
        }
    }
    Ok(files)
}

fn parse(dir: &Path, files: &Files) -> Result<Project> {
    let meta: ProjectMeta = match files.get(META_FILE) {
        Some(data) => parse_yaml(dir, META_FILE, data)?,
        None => bail!("reading {}: no such file", dir.join(META_FILE).display()),
    };
    let topology: Vec<Area> = parse_opt(dir, files, TOPOLOGY_FILE)?;
    let groups: Vec<GroupAddressEntry> = parse_opt(dir, files, GROUPS_FILE)?;
    let group_ranges: Vec<GroupRange> = parse_opt(dir, files, RANGES_FILE)?;
    let locations: Vec<Space> = parse_opt(dir, files, LOCATIONS_FILE)?;
    let unassigned: Vec<UnassignedDevice> = parse_opt(dir, files, UNASSIGNED_FILE)?;
    let mut devices = Vec::new();
    for (path, data) in files.range(format!("{DEVICES_DIR}/")..) {
        if !path.starts_with(&format!("{DEVICES_DIR}/")) {
            break;
        }
        let dev: DeviceInstance = parse_yaml(dir, path, data)?;
        devices.push(dev);
    }
    let mut project = Project { meta, topology, groups, devices, group_ranges, locations, unassigned };
    project.sort();
    Ok(project)
}

fn parse_yaml<T: DeserializeOwned>(dir: &Path, name: &str, data: &[u8]) -> Result<T> {
    serde_yaml::from_slice(data).with_context(|| format!("parsing {}", dir.join(name).display()))
}

fn parse_opt<T: DeserializeOwned + Default>(dir: &Path, files: &Files, name: &str) -> Result<T> {
    match files.get(name) {
        Some(data) => parse_yaml(dir, name, data),
        None => Ok(T::default()),
    }
}

/// The files a project consists of, by relative path. Ranges, locations and
/// devices without an address have a file only when there are any, so
/// projects without them keep their four files.
fn render(project: &Project) -> Result<BTreeMap<String, String>> {
    let mut p = project.clone();
    p.sort();
    let mut out = BTreeMap::new();
    out.insert(META_FILE.to_string(), yaml(&p.meta)?);
    out.insert(TOPOLOGY_FILE.to_string(), yaml(&p.topology)?);
    out.insert(GROUPS_FILE.to_string(), yaml(&p.groups)?);
    if !p.group_ranges.is_empty() {
        out.insert(RANGES_FILE.to_string(), yaml(&p.group_ranges)?);
    }
    if !p.locations.is_empty() {
        out.insert(LOCATIONS_FILE.to_string(), yaml(&p.locations)?);
    }
    if !p.unassigned.is_empty() {
        out.insert(UNASSIGNED_FILE.to_string(), yaml(&p.unassigned)?);
    }
    for dev in &p.devices {
        out.insert(device_file(dev.ia), yaml(dev)?);
    }
    Ok(out)
}

fn yaml<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_yaml::to_string(value)?)
}

/// Bring the files on disk (`old`) to `new`: write what differs, remove
/// what is no longer part of the project (a removed device must not come
/// back on the next load).
fn store(dir: &Path, old: &Files, new: &BTreeMap<String, String>) -> Result<()> {
    fs::create_dir_all(dir.join(DEVICES_DIR))
        .with_context(|| format!("creating {}", dir.join(DEVICES_DIR).display()))?;
    for (path, text) in new {
        write::write_if_changed(&dir.join(path), text, old.get(path).map(Vec::as_slice))?;
    }
    for path in old.keys().filter(|p| !new.contains_key(*p)) {
        write::remove(&dir.join(path))?;
    }
    Ok(())
}

fn revs_of(files: &Files) -> Revs {
    files.iter().map(|(p, data)| (p.clone(), rev_of(data))).collect()
}

fn rev_of(data: &[u8]) -> String {
    hex16(&Sha1::digest(data))
}

fn hex16(digest: &[u8]) -> String {
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use knx_core::{Area, DeviceRef, GroupObjectLink, GroupRange, Line, Medium, ObjectSettings, ParameterValue, Space};

    #[test]
    fn roundtrip_preserves_data_and_order() {
        let dir = std::env::temp_dir().join("knx-store-roundtrip");
        let _ = fs::remove_dir_all(&dir);

        let mut project = Project::default();
        project.meta.name = "test".to_string();
        // Insert out of order to verify sorting on save.
        project.topology.push(Area {
            number: 2,
            name: "Area 2".into(),
            lines: vec![Line {
                number: 1,
                name: "Line 1".into(),
                medium: Some(Medium::Ip),
                description: None,
                devices: vec![DeviceRef {
                    ia: "2.1.3".parse().unwrap(),
                    name: "Actuator".into(),
                    hardware: "M-0083_H-180-0_HP-00B4-32-3919".into(),
                    application: None,
                    knxprod: None,
                    product: None,
                    description: Some("Kitchen".into()),
                    comment: None,
                    serial_number: Some("0083:12345678".into()),
                }],
            }],
        });
        project.topology.push(Area {
            number: 1,
            name: "Area 1".into(),
            lines: vec![],
        });
        project.groups.push(GroupAddressEntry {
            ga: "1/2/3".parse().unwrap(),
            name: "Light".into(),
            dpt: Some("DPST-1-1".into()),
            unfiltered: false,
            description: None,
            comment: None,
        });
        project.group_ranges.push(GroupRange {
            start: "1/0/0".parse().unwrap(),
            end: "1/7/255".parse().unwrap(),
            name: "Lights".into(),
            description: None,
            ranges: vec![],
        });
        project.locations.push(Space {
            kind: "Building".into(),
            name: "House".into(),
            number: None,
            usage: None,
            description: None,
            devices: vec!["2.1.3".parse().unwrap(), "psu-1".parse().unwrap()],
            spaces: vec![],
        });
        project.unassigned.push(UnassignedDevice {
            id: "psu-1".into(),
            line: Some("2.1".parse().unwrap()),
            name: "Power supply".into(),
            hardware: "M-0162_H-KNX.2D40E.2D1280-1_HP".into(),
            knxprod: None,
            product: None,
            description: None,
            comment: None,
            serial_number: None,
        });
        project.devices.push(DeviceInstance {
            ia: "2.1.3".parse().unwrap(),
            parameters: vec![ParameterValue {
                id: "param-b".into(),
                value: serde_yaml::Value::Bool(true),
            }],
            links: vec![GroupObjectLink {
                object_number: 1,
                ga: "1/2/3".parse().unwrap(),
                send: true,
            }],
            objects: vec![ObjectSettings { object_number: 1, transmit: Some(false), ..Default::default() }],
        });

        init(&dir, &project).unwrap();
        let unassigned = fs::read_to_string(dir.join(UNASSIGNED_FILE)).unwrap();
        assert!(unassigned.starts_with("- id: psu-1\n  line: '2.1'\n"), "{unassigned}");
        assert!(fs::read_to_string(dir.join(LOCATIONS_FILE)).unwrap().contains("  - 2.1.3\n  - psu-1\n"));
        let loaded = read(&dir).unwrap().project;

        let mut expected = project.clone();
        expected.sort();
        assert_eq!(loaded, expected);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removed_devices_are_deleted() {
        let dir = std::env::temp_dir().join("knx-store-remove");
        let _ = fs::remove_dir_all(&dir);
        let mut project = Project::default();
        project.devices.push(DeviceInstance {
            ia: "1.1.3".parse().unwrap(),
            parameters: vec![],
            links: vec![],
            objects: vec![],
        });
        init(&dir, &project).unwrap();
        assert!(dir.join("devices/1.1.3.yaml").is_file());
        modify(&dir, |p| {
            p.devices.clear();
            Ok(())
        })
        .unwrap();
        assert!(!dir.join("devices/1.1.3.yaml").exists());
        assert!(!dir.join(UNASSIGNED_FILE).exists());
        assert!(read(&dir).unwrap().project.devices.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    fn fresh(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("knx-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        init(&dir, &Project::default()).unwrap();
        dir
    }

    fn group(n: u8) -> GroupAddressEntry {
        GroupAddressEntry {
            ga: knx_core::GroupAddress::new(1, 1, n).unwrap(),
            name: format!("g{n}"),
            dpt: None,
            unfiltered: false,
            description: None,
            comment: None,
        }
    }

    #[test]
    fn init_ignores_the_lock_file() {
        let dir = fresh("init");
        assert_eq!(fs::read_to_string(dir.join(".gitignore")).unwrap(), ".knxcfg.lock\n");
        assert!(init(&dir, &Project::default()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_changed_files_are_written() {
        let dir = fresh("changed");
        let before = fs::metadata(dir.join("topology.yaml")).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (_, revs) = modify_checked(&dir, &Revs::new(), |p| {
            p.groups.push(group(1));
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::metadata(dir.join("topology.yaml")).unwrap().modified().unwrap(), before);
        assert_eq!(revs, read(&dir).unwrap().revs);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_revision_is_refused() {
        let dir = fresh("conflict");
        let seen = read(&dir).unwrap();
        let groups = |s: &Snapshot| Revs::from([("groups.yaml".to_string(), s.revs["groups.yaml"].clone())]);
        // someone else changes groups.yaml
        modify(&dir, |p| {
            p.groups.push(group(1));
            Ok(())
        })
        .unwrap();
        let err = modify_checked(&dir, &groups(&seen), |p| {
            p.groups.push(group(2));
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.downcast_ref::<Conflict>(), Some(&Conflict { file: "groups.yaml".into() }));
        assert_eq!(read(&dir).unwrap().project.groups.len(), 1);
        // a revision of another file does not matter
        let topo = Revs::from([("topology.yaml".to_string(), seen.revs["topology.yaml"].clone())]);
        modify_checked(&dir, &topo, |p| {
            p.groups.push(group(2));
            Ok(())
        })
        .unwrap();
        // a file expected not to exist
        let none = Revs::from([("devices/1.1.1.yaml".to_string(), String::new())]);
        modify_checked(&dir, &none, |_| Ok(())).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_change_writes_nothing() {
        let dir = fresh("failed");
        let rev = read(&dir).unwrap().rev();
        let r: Result<()> = modify(&dir, |p| {
            p.groups.push(group(1));
            anyhow::bail!("no")
        });
        assert!(r.is_err());
        assert_eq!(read(&dir).unwrap().rev(), rev);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Concurrent changes are serialized: none is lost.
    #[test]
    fn concurrent_changes_are_all_kept() {
        let dir = fresh("concurrent");
        let threads: Vec<_> = (1..=16u8)
            .map(|n| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    modify(&dir, |p| {
                        p.groups.push(group(n));
                        Ok(())
                    })
                    .unwrap()
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(read(&dir).unwrap().project.groups.len(), 16);
        let _ = fs::remove_dir_all(&dir);
    }
}
