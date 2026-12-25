//! What knxcfg does, as functions that return data: the CLI prints their
//! results, `knxcfg rpc` sends them as JSON. Every change goes through
//! [`project::Store`], so it runs under the project lock (see `knx-store`).

pub mod bus;
pub mod device;
pub mod download;
pub mod exchange;
pub mod products;
pub mod project;
pub mod readback;
pub mod state;
