//! Which applications a knxprod provides, also when ETS trimmed it. Uses
//! `refs/knxprod` (untracked); skipped without it.

use std::io::{Read, Write};
use std::path::PathBuf;

fn sample() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../refs/knxprod/MDT_KP_BE_02_Universal_Interface_V32a.knxprod");
    if p.is_file() { Some(p) } else { eprintln!("skipping: {} not found", p.display()); None }
}

#[test]
fn full_knxprod_provides_every_catalog_entry() {
    let Some(path) = sample() else { return };
    let kp = knx_prod::KnxProd::open(&path).unwrap();
    assert_eq!(kp.provided().len(), 4);
    assert_eq!(kp.application_id("M-0083_H-182-0_HP-00B6-32-9642"), Some("M-0083_A-00B6-32-9642"));
    let entries = kp.entries().unwrap();
    assert!(entries.windows(2).all(|w| w[0].name < w[1].name));
    assert!(entries.iter().any(|e| e.name == "M-0083/M-0083_A-00B6-32-9642.xml" && e.size == 1269537));
}

#[test]
fn trimmed_knxprod_does_not_provide_left_out_applications() {
    let Some(path) = sample() else { return };
    let mut src = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let dest = std::env::temp_dir().join(format!("knx-prod-trimmed-{}.knxprod", std::process::id()));
    let mut out = zip::ZipWriter::new(std::fs::File::create(&dest).unwrap());
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        if e.is_dir() || (e.name().contains("_A-") && !e.name().contains("00B6-32-9642")) {
            continue;
        }
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        out.start_file(e.name(), zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap();

    let kp = knx_prod::KnxProd::open(&dest).unwrap();
    std::fs::remove_file(&dest).unwrap();
    assert_eq!(kp.products.len(), 4, "the catalog still lists all products");
    assert_eq!(kp.provided().into_iter().collect::<Vec<_>>(), ["M-0083_H-182-0_HP-00B6-32-9642"]);
    assert!(!kp.provides("M-0083_H-180-0_HP-00B4-32-3919"));
}
