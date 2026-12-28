// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx disk perf [<uart.log>]` — the boot medium's speed in a run log, raw and through the
//!          user's file system, beside the stock system's, with the bound named (`disk_perf`,
//!          TASK-0318 P1).
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tools/nx/tests/disk_cli.rs

use crate::disk_perf;
use crate::error::{ExecResult, ExitClass, NxError};
use clap::{Args, Subcommand};
use std::fmt::Write as _;
use std::path::PathBuf;

/// `nx disk` — the storage as a run log shows it.
#[derive(Args, Debug)]
pub(crate) struct DiskArgs {
    #[command(subcommand)]
    pub(crate) action: DiskAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum DiskAction {
    /// The storage's speed: the disk in runs and in short requests, one file, and what bounds it.
    Perf(DiskPerfArgs),
}

#[derive(Args, Debug)]
pub(crate) struct DiskPerfArgs {
    /// UART log of a run (default: build/logs/latest/uart.log).
    pub(crate) log: Option<PathBuf>,
    /// Exit non-zero unless the reading is whole: a file both ways with the disk's part of it, no
    /// FAIL line. A target missed is said and stays green.
    #[arg(long)]
    pub(crate) check: bool,
}

pub(crate) fn handle_disk(args: DiskArgs) -> ExecResult {
    let DiskAction::Perf(args) = args.action;
    let (log, text) = crate::cli_net::open_log(args.log)?;
    let Some(reading) = disk_perf::read(&text) else {
        let none = format!("no `blkd: perf` line in {}", log.display());
        return if args.check {
            Err(NxError::new(ExitClass::ValidationReject, none))
        } else {
            Ok((ExitClass::Success, none, false, None))
        };
    };
    // Outside a checkout there is nothing to set the reading against.
    let stock = match crate::commands::ledger::root() {
        Ok(root) => {
            disk_perf::reference(&root).map_err(|e| NxError::new(ExitClass::Internal, e))?
        }
        Err(_) => None,
    };
    let mut out = disk_perf::render(&reading, stock);
    let bad = disk_perf::problems(&reading);
    for b in &bad {
        let _ = writeln!(out, "  {b}");
    }
    if args.check && !bad.is_empty() {
        out.push_str("check FAILED");
        return Err(NxError::new(ExitClass::ValidationReject, out));
    }
    if args.check {
        out.push_str("check ok");
    }
    Ok((ExitClass::Success, out.trim_end().to_string(), false, None))
}
