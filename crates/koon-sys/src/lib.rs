//! Shared system helpers for Kōon OS utilities.
//!
//! * [`cmd`] — `which`, captured [`run`]/[`run_ok`] and streamed
//!   [`stream_command`] process execution.
//! * [`fs`] — XDG directories and atomic file writes.
//! * [`hidraw`] — hidraw devices (WebHID) and the udev rule that grants one.
//! * [`nvidia`] — NVIDIA telemetry through `nvidia-smi`.
//! * [`pci`] — read-only sysfs queries for PCI devices.
//! * [`privilege`] — `pkexec` elevation for GUI-launched privileged commands.
//! * [`sensors`] — temperatures and memory pressure.
//! * [`widevine`] — where Kōon Browser finds the Widevine CDM.
//!
//! This crate deliberately has no GUI dependency so it can be used from
//! headless CLI modes and daemons as well.

pub mod cmd;
pub mod fs;
pub mod hidraw;
pub mod nvidia;
pub mod pci;
pub mod privilege;
pub mod sensors;
pub mod widevine;

pub use cmd::{
    CmdEvent, CommandSpec, Output, OutputStream, SysError, run, run_bytes, run_ok, run_with_stdin,
    spawn_detached, stream_command, which,
};
pub use fs::{cache_dir, config_dir, data_dir, home_dir, remove_file, runtime_dir, write_bytes, write_file};
pub use privilege::{elevate, elevate_with, is_root};
