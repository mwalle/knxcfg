//! Product store: a set of directories holding `.knxprod` files that the CLI
//! searches automatically so commands only need a `Hardware2ProgramRefId`
//! (h2p), not a file path.
//!
//! Search order for `resolve`:
//! 1. an explicit `--knxprod <file>` override (validated to provide the h2p),
//! 2. the device's recorded knxprod path (D13 fast path, if the file exists;
//!    relative paths are relative to the project),
//! 3. the project's `vendor/` directory,
//! 4. the global store directory.
//!
//! The global store lives at `$XDG_DATA_HOME/knxcfg/knxprod` (fallback
//! `~/.local/share/knxcfg/knxprod`). Files can be copied into either store by
//! hand or with `knxcfg import-product <file>` (project `vendor/` by default,
//! `--global` for the global store).

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// The global product-store directory (auto-scanned).
pub fn global_store_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("knxcfg").join("knxprod")
}

/// The project-local vendored knxprod directory (`<project>/vendor`).
pub fn vendor_dir(project: &Path) -> PathBuf {
    project.join("vendor")
}

/// The knxprod path to record for a device: relative to the project when the
/// file lives inside it (e.g. `vendor/…`), so the project stays portable
/// through git; otherwise the absolute path (the h2p lookup in the stores is
/// the fallback when it does not exist on another machine).
pub fn record_path(project: &Path, file: &Path) -> String {
    let abs = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if let Ok(root) = std::fs::canonicalize(project) {
        if let Ok(rel) = abs.strip_prefix(&root) {
            return rel.to_string_lossy().into_owned();
        }
    }
    abs.to_string_lossy().into_owned()
}

/// What [`import_files`] did with a file.
pub enum Imported<'a> {
    /// Copied to this path.
    Copied(&'a Path),
    /// Not copied: the store already provides every application of the file,
    /// with these files.
    AlreadyProvided(&'a Path, &'a [PathBuf]),
}

/// Copy knxprod files into a store directory (global or project vendor).
/// A file is skipped when the store's files already provide all of its
/// applications, so importing a product twice or importing one that an ETS
/// project import already unpacked does not add a duplicate. `imported` is
/// told about each file.
pub fn import_files(files: &[PathBuf], dest: &Path, imported: &mut dyn FnMut(Imported)) -> Result<()> {
    std::fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    for f in files {
        let name = f
            .file_name()
            .ok_or_else(|| anyhow!("{} has no file name", f.display()))?;
        let kp = open(f)?;
        let provided = kp.provided();
        if provided.is_empty() {
            bail!("{} provides no application program", f.display());
        }
        let mut by = Vec::new();
        let mut missing = provided.clone();
        for existing in knxprod_files(dest)? {
            let other = open(&existing)?;
            let before = missing.len();
            missing.retain(|h2p| !(other.provides(h2p) && other.application_id(h2p) == kp.application_id(h2p)));
            if missing.len() < before {
                by.push(existing);
            }
        }
        if missing.is_empty() {
            imported(Imported::AlreadyProvided(f, &by));
            continue;
        }
        let dst = dest.join(name);
        if dst.exists() {
            bail!(
                "{} already exists (remove it first or import into a different store)",
                dst.display()
            );
        }
        std::fs::copy(f, &dst)
            .with_context(|| format!("copying {} to {}", f.display(), dst.display()))?;
        imported(Imported::Copied(&dst));
    }
    Ok(())
}

/// Find the knxprod file that provides `h2p`.
///
/// * `project` — project root (its `vendor/` dir is searched).
/// * `recorded` — knxprod path recorded on the device at `add` time.
/// * `explicit` — `--knxprod <file>` override.
pub fn resolve(
    h2p: &str,
    project: Option<&Path>,
    recorded: Option<&Path>,
    explicit: Option<&Path>,
) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if !provides(p, h2p)? {
            bail!("{} does not provide {h2p}", p.display());
        }
        return Ok(p.to_path_buf());
    }

    if let Some(p) = recorded {
        // Recorded paths inside the project are stored relative to it.
        let p = match project {
            Some(dir) if p.is_relative() => dir.join(p),
            _ => p.to_path_buf(),
        };
        if p.is_file() {
            return Ok(p);
        }
    }

    if let Some(p) = find(h2p, project)? {
        return Ok(p);
    }

    bail!(
        "no knxprod provides {h2p}; import one with `knxcfg import-product <file>` \
         or pass --knxprod <file>"
    )
}

/// The knxprod with the catalog entry of `h2p`, for hardware exported or
/// shown without an application program: the recorded path if it exists,
/// else [`find_hardware`].
pub fn resolve_hardware(h2p: &str, project: Option<&Path>, recorded: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = recorded {
        let p = match project {
            Some(dir) if p.is_relative() => dir.join(p),
            _ => p.to_path_buf(),
        };
        if p.is_file() {
            return Ok(p);
        }
    }
    find_hardware(h2p, project)?.ok_or_else(|| {
        anyhow::anyhow!("no knxprod lists {h2p}; import one with `knxcfg import-product <file>`")
    })
}

/// Search the project's `vendor/` directory, then the global store.
pub fn find(h2p: &str, project: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(dir) = project {
        if let Some(p) = find_in_dir(&vendor_dir(dir), h2p)? {
            return Ok(Some(p));
        }
    }
    find_in_dir(&global_store_dir(), h2p)
}

/// The knxprod whose catalog lists `h2p`, for hardware without an
/// application program (see [`find`] for the others): the project's
/// `vendor/` first, then the global store, the first file by name.
pub fn find_hardware(h2p: &str, project: Option<&Path>) -> Result<Option<PathBuf>> {
    let mut dirs = Vec::new();
    if let Some(dir) = project {
        dirs.push(vendor_dir(dir));
    }
    dirs.push(global_store_dir());
    for dir in dirs {
        for f in knxprod_files(&dir)? {
            if open(&f)?.lists(h2p) {
                return Ok(Some(f));
            }
        }
    }
    Ok(None)
}

/// Sorted `.knxprod` files in a directory (empty if it does not exist).
pub fn knxprod_files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let is_knxprod = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("knxprod"))
            .unwrap_or(false);
        if is_knxprod {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// Search a directory for a knxprod file that provides `h2p`. Several files
/// may provide it with the same application program (a manufacturer's
/// knxprod and the product data of an ETS project, say): then the first one
/// by name is taken. Only different application programs for one `h2p` are
/// ambiguous.
fn find_in_dir(dir: &Path, h2p: &str) -> Result<Option<PathBuf>> {
    let mut matches: Vec<(PathBuf, String)> = Vec::new();
    for f in knxprod_files(dir)? {
        let kp = open(&f)?;
        if kp.provides(h2p) {
            let app = kp.application_id(h2p).unwrap_or_default().to_string();
            matches.push((f, app));
        }
    }
    let Some((first, app)) = matches.first() else { return Ok(None) };
    let differing: Vec<String> = matches
        .iter()
        .filter(|(_, a)| a != app)
        .map(|(f, a)| format!("{} ({a})", f.display()))
        .collect();
    if !differing.is_empty() {
        bail!(
            "{h2p} resolves to different application programs: {} ({app}), {}; \
             disambiguate with --knxprod <file>",
            first.display(),
            differing.join(", ")
        );
    }
    Ok(Some(first.clone()))
}

/// Whether a knxprod file provides the given Hardware2ProgramRefId: its
/// catalog lists it and it holds the application program.
fn provides(path: &Path, h2p: &str) -> Result<bool> {
    Ok(open(path)?.provides(h2p))
}

/// A knxprod file, parsed once per process and kept while the file is
/// unchanged (by length and modification time), so a long-running caller
/// such as `knxcfg rpc` does not parse it again for every request.
pub fn open(path: &Path) -> Result<Arc<knx_prod::KnxProd>> {
    let key = cache_key(path)?;
    if let Some(kp) = cache().lock().unwrap().knxprods.get(&key) {
        return Ok(kp.clone());
    }
    let kp = Arc::new(knx_prod::KnxProd::open(path).with_context(|| format!("reading {}", path.display()))?);
    cache().lock().unwrap().knxprods.insert(key, kp.clone());
    Ok(kp)
}

/// The application program `h2p` resolves to in a knxprod file, cached as
/// [`open`] caches the file.
pub fn application(path: &Path, h2p: &str) -> Result<Arc<knx_prod::ApplicationProgram>> {
    let key = (cache_key(path)?, h2p.to_string());
    if let Some(ap) = cache().lock().unwrap().applications.get(&key) {
        return Ok(ap.clone());
    }
    let kp = open(path)?;
    let ap = Arc::new(kp.application_program(h2p).with_context(|| format!("resolving {h2p}"))?);
    cache().lock().unwrap().applications.insert(key, ap.clone());
    Ok(ap)
}

type CacheKey = (PathBuf, u64, Option<std::time::SystemTime>);

#[derive(Default)]
struct Cache {
    knxprods: HashMap<CacheKey, Arc<knx_prod::KnxProd>>,
    applications: HashMap<(CacheKey, String), Arc<knx_prod::ApplicationProgram>>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn cache_key(path: &Path) -> Result<CacheKey> {
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Ok((path, meta.len(), meta.modified().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Option<PathBuf> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../refs/knxprod/MDT_KP_BE_02_Universal_Interface_V32a.knxprod");
        if p.is_file() {
            Some(p)
        } else {
            eprintln!("skipping: {} not found", p.display());
            None
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("knx-ops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn import_skips_a_knxprod_the_store_already_provides() {
        let Some(src) = sample() else { return };
        let dir = temp_dir("import-dup");
        let mut log = Vec::new();
        let mut record = |r: Imported| {
            log.push(match r {
                Imported::Copied(_) => "copied".to_string(),
                Imported::AlreadyProvided(_, by) => format!("skipped ({})", by.len()),
            })
        };
        import_files(&[src.clone()], &dir, &mut record).unwrap();
        import_files(&[src], &dir, &mut record).unwrap();
        assert_eq!(log, ["copied", "skipped (1)"]);
        assert_eq!(knxprod_files(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_with_the_same_application_are_not_ambiguous() {
        let Some(src) = sample() else { return };
        let dir = temp_dir("same-app");
        std::fs::copy(&src, dir.join("a.knxprod")).unwrap();
        std::fs::copy(&src, dir.join("b.knxprod")).unwrap();
        let found = find_in_dir(&dir, "M-0083_H-182-0_HP-00B6-32-9642").unwrap();
        assert_eq!(found, Some(dir.join("a.knxprod")));
        assert_eq!(find_in_dir(&dir, "M-0083_H-999-0_HP-0000-00-0000").unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
