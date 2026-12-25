//! `state/<ia>.yaml`: what is loaded in each device (`knx_core::DeviceState`,
//! `docs/download-tracking.md`). Kept next to the configuration and
//! committed with it, but not part of it: a change here is no edit, so these
//! files are not in a [`crate::Snapshot`]'s revisions.

use anyhow::{Context, Result};
use knx_core::{DeviceState, IndividualAddress};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::lock::{Mode, ProjectLock};
use crate::write;

pub const STATE_DIR: &str = "state";

/// The relative path of a device's state file.
pub fn state_file(ia: IndividualAddress) -> String {
    format!("{STATE_DIR}/{ia}.yaml")
}

/// The state of every device that has one.
pub fn read_all(dir: &Path) -> Result<BTreeMap<IndividualAddress, DeviceState>> {
    let _lock = ProjectLock::acquire(dir, Mode::Shared)?;
    read_all_locked(dir)
}

fn read_all_locked(dir: &Path) -> Result<BTreeMap<IndividualAddress, DeviceState>> {
    let mut out = BTreeMap::new();
    let state_dir = dir.join(STATE_DIR);
    if !state_dir.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(&state_dir).with_context(|| format!("reading {}", state_dir.display()))? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
            continue;
        }
        let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let state: DeviceState =
            serde_yaml::from_slice(&data).with_context(|| format!("parsing {}", path.display()))?;
        out.insert(state.ia, state);
    }
    Ok(out)
}

/// The state of `ia`, if it has one.
pub fn read(dir: &Path, ia: IndividualAddress) -> Result<Option<DeviceState>> {
    let _lock = ProjectLock::acquire(dir, Mode::Shared)?;
    read_locked(dir, ia)
}

fn read_locked(dir: &Path, ia: IndividualAddress) -> Result<Option<DeviceState>> {
    let path = dir.join(state_file(ia));
    match fs::read(&path) {
        Ok(data) => Ok(Some(serde_yaml::from_slice(&data).with_context(|| format!("parsing {}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Change the state of `ia` under the project lock: `change` gets the
/// current one and returns the new one, `None` to remove it.
pub fn update(
    dir: &Path,
    ia: IndividualAddress,
    change: impl FnOnce(Option<DeviceState>) -> Result<Option<DeviceState>>,
) -> Result<()> {
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    let new = change(read_locked(dir, ia)?)?;
    store_locked(dir, ia, new.as_ref())
}

fn store_locked(dir: &Path, ia: IndividualAddress, state: Option<&DeviceState>) -> Result<()> {
    let path = dir.join(state_file(ia));
    match state {
        Some(s) => {
            let mut s = s.clone();
            s.ia = ia;
            let current = fs::read(&path).ok();
            write::write_if_changed(&path, &serde_yaml::to_string(&s)?, current.as_deref())?;
        }
        None if path.exists() => write::remove(&path)?,
        None => {}
    }
    Ok(())
}

/// Write `state`, replacing what `state.ia` had.
pub fn write(dir: &Path, state: &DeviceState) -> Result<()> {
    update(dir, state.ia, |_| Ok(Some(state.clone())))
}

/// Remove the state of `ia`.
pub fn remove(dir: &Path, ia: IndividualAddress) -> Result<()> {
    update(dir, ia, |_| Ok(None))
}

/// The state of `from` becomes that of `to` (a new individual address),
/// changed by `change`.
pub fn rename(
    dir: &Path,
    from: IndividualAddress,
    to: IndividualAddress,
    change: impl FnOnce(&mut DeviceState),
) -> Result<()> {
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    let Some(mut s) = read_locked(dir, from)? else { return Ok(()) };
    change(&mut s);
    store_locked(dir, to, Some(&s))?;
    store_locked(dir, from, None)
}

/// Make `state/` hold exactly `states`: write them, remove the others.
pub fn replace_all(dir: &Path, states: &[DeviceState]) -> Result<()> {
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    let old = read_all_locked(dir)?;
    for s in states {
        store_locked(dir, s.ia, Some(s))?;
    }
    for ia in old.keys().filter(|ia| !states.iter().any(|s| s.ia == **ia)) {
        store_locked(dir, *ia, None)?;
    }
    Ok(())
}

/// Remove the state of the devices `keep` says no to.
pub fn retain(dir: &Path, mut keep: impl FnMut(IndividualAddress) -> bool) -> Result<()> {
    let _lock = ProjectLock::acquire(dir, Mode::Exclusive)?;
    for ia in read_all_locked(dir)?.into_keys() {
        if !keep(ia) {
            store_locked(dir, ia, None)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_rename_remove() {
        let dir = std::env::temp_dir().join(format!("knx-store-state-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        crate::init(&dir, &knx_core::Project::default()).unwrap();
        let ia: IndividualAddress = "1.1.5".parse().unwrap();
        let s = DeviceState { ia, source: "download".into(), address: true, image: Some("ab".into()), ..Default::default() };
        write(&dir, &s).unwrap();
        let text = fs::read_to_string(dir.join("state/1.1.5.yaml")).unwrap();
        assert!(text.starts_with("ia: 1.1.5\nsource: download\n"), "{text}");
        assert_eq!(read(&dir, ia).unwrap(), Some(s.clone()));

        let to: IndividualAddress = "1.1.6".parse().unwrap();
        rename(&dir, ia, to, |s| s.address = false).unwrap();
        assert_eq!(read(&dir, ia).unwrap(), None);
        let moved = read(&dir, to).unwrap().unwrap();
        assert_eq!((moved.ia, moved.address, moved.image.as_deref()), (to, false, Some("ab")));

        replace_all(&dir, &[]).unwrap();
        assert!(read_all(&dir).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
