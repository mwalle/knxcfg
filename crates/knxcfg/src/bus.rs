//! Bus access commands (M4): print what `knx_ops::bus` reads.
//!
//! The interface is `--interface /dev/hidrawN`, a KNXnet/IP tunnelling
//! server (`--interface 192.168.77.1` or `192.168.77.1:3671`), or the only
//! `hidraw` device whose report descriptor looks like a KNX USB Interface
//! Device (`knx_transport::hidraw::is_knx_descriptor`).

use anyhow::Result;
use knx_ops::bus::{self, open, parse_ia, parse_u16};
use std::path::Path;
use std::time::Duration;

/// `knxcfg interfaces`: list the `hidraw` devices, KNX candidates marked.
pub fn cmd_interfaces() -> Result<()> {
    let devices = bus::interfaces()?;
    if devices.is_empty() {
        println!("no hidraw devices");
        return Ok(());
    }
    for d in devices {
        println!(
            "{} {:04x}:{:04x} {}{}",
            d.path.display(),
            d.vendor,
            d.product,
            d.name,
            if d.knx { "  [KNX]" } else { "" }
        );
    }
    Ok(())
}

/// `knxcfg device-info <ia>`: bus status and the device descriptor
/// (mask version).
pub fn cmd_device_info(interface: Option<&Path>, ia: &str) -> Result<()> {
    let ia = parse_ia(ia)?;
    let mut t = open(interface)?;
    let mask = bus::device_info(&mut *t, ia)?;
    println!("{ia}: mask version {mask:04X}h");
    Ok(())
}

/// `knxcfg mem-read <ia> <address> <count>`: hex dump of device memory.
pub fn cmd_mem_read(interface: Option<&Path>, ia: &str, address: &str, count: usize) -> Result<()> {
    let ia = parse_ia(ia)?;
    let address = parse_u16(address)?;
    let mut t = open(interface)?;
    let data = bus::mem_read(&mut *t, ia, address, count)?;
    for (i, line) in data.chunks(16).enumerate() {
        let hex: Vec<String> = line.iter().map(|b| format!("{b:02x}")).collect();
        println!("{:04x}: {}", address as usize + i * 16, hex.join(" "));
    }
    Ok(())
}

/// `knxcfg go-read <ia> <object>`: value, status and config of a group
/// object through Group Object Diagnostics (`03_05_01 §4.8.1`).
pub fn cmd_go_read(interface: Option<&Path>, ia: &str, object: u16) -> Result<()> {
    let ia = parse_ia(ia)?;
    let mut t = open(interface)?;
    let r = bus::go_read(&mut *t, ia, object)?;
    println!("{ia} group object {object}: {}", r.value);
    println!("  status: {}", r.status);
    match r.config {
        Ok(config) => println!("  config: {config}"),
        Err(e) => println!("  config: {e}"),
    }
    Ok(())
}

/// `knxcfg prog-ia <ia> [--serial <sn>]`: assign an Individual Address to
/// the device in programming mode (`NM_IndividualAddress_Write`) or to the
/// device with a KNX Serial Number (`NM_IndividualAddress_SerialNumber_Write`).
pub fn cmd_prog_ia(
    project: Option<&Path>,
    interface: Option<&Path>,
    ia: &str,
    serial: Option<&str>,
    wait: Duration,
) -> Result<()> {
    let ia = parse_ia(ia)?;
    if let Some(why) = ia.reserved_reason() {
        anyhow::bail!("{ia}: {why}");
    }
    if let Some(sn) = serial {
        bus::parse_serial(sn)?;
    }
    let mut t = open(interface)?;
    let summary = bus::prog_ia(&mut *t, ia, serial, wait, &mut |m| eprintln!("{m}"))?;
    println!("{summary}");
    if let Some(dir) = project {
        if knx_ops::state::record_prog_ia(dir, ia, serial)? {
            println!("recorded in {}", knx_store::state::state_file(ia));
        }
    }
    Ok(())
}
