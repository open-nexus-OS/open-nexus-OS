// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the many-files methods of `svc.files` (RFC-0133) as the DSL sees them —
//! `trash`/`restore`/`purge`/`copyInto`/`moveInto` → `FileBatch { done, failed, paths }` and
//! `summary` → `FileSummary { count, name, kind, sizeText, date, oldest }`. The loop and its
//! order of requests live in `file_batch_run.rs` (host-tested); this file wires it to the files
//! slot through `call_reply` (so an effect's run records and stops, `effect_replay.rs`) and
//! builds the records.
//!
//! Markers: one per write run, numbers only — file names and paths are user data and never
//! reach a log line. `summary` runs on every selection change and says nothing.
//!
//! OWNERS: @ui @runtime
//! STATUS: Functional (RFC-0133)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the loop `svc_calls_tests.rs` (host); the transport QEMU
//!   (`apphost: dsl svc files.<method> ok (done=N failed=M)`)

#![cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]

use crate::effect_files::{format_size, stub_date, stub_date_key};
use crate::effect_host::{
    raw_marker, str_of, AppEffectHost, ERR_SVC_SHAPE, ERR_SVC_UNAVAILABLE, ERR_SVC_UNKNOWN,
};
use crate::file_batch::split_batch;
use crate::file_batch_run::{op_stat, run, Batch, Exchange, Method};
use alloc::string::String;
use alloc::vec::Vec;
use nexus_dsl_runtime::Value;
use nexus_vfs_types::{FileKind, MAX_PATH_LEN};

/// The record symbols of `FileBatch`/`FileSummary` the host has no field for yet (`name`,
/// `kind`, `sizeText`, `date` are the listing's own symbols). Interned only when a page reads
/// them (the `icon_sym` pattern).
pub(crate) struct BatchSyms {
    done: Option<u32>,
    failed: Option<u32>,
    paths: Option<u32>,
    count: Option<u32>,
    oldest: Option<u32>,
}

impl BatchSyms {
    pub(crate) fn new(symbols: &[String]) -> Self {
        let sym = |name: &str| symbols.iter().position(|s| s == name).map(|i| i as u32);
        Self {
            done: sym("done"),
            failed: sym("failed"),
            paths: sym("paths"),
            count: sym("count"),
            oldest: sym("oldest"),
        }
    }
}

/// The file service as the batch loop sees it: one exchange on the files slot — recorded and
/// replayed inside an effect's run, waited for outside it.
pub(crate) struct VfsLink<'a> {
    host: &'a AppEffectHost,
    slot: u32,
}

impl Exchange for VfsLink<'_> {
    fn exchange(&self, req: &[u8], resp: &mut [u8]) -> Result<usize, u32> {
        self.host.call_reply(self.slot, req, resp)?.ok_or(ERR_SVC_UNAVAILABLE)
    }
}

/// A record from `(symbol, value)` pairs: the fields the program reads, field-sorted.
fn record(fields: impl IntoIterator<Item = (Option<u32>, Value)>) -> Value {
    let mut out: Vec<(u32, Value)> =
        fields.into_iter().filter_map(|(sym, value)| sym.map(|s| (s, value))).collect();
    out.sort_by_key(|(sym, _)| *sym);
    Value::Record(out)
}

impl AppEffectHost {
    /// The file service's link, `ERR_SVC_UNKNOWN` when the app holds no files route.
    pub(crate) fn files_link(&self) -> Result<VfsLink<'_>, u32> {
        let slot = Self::svc_send_slot("files").ok_or(ERR_SVC_UNKNOWN)?;
        Ok(VfsLink { host: self, slot })
    }

    /// `svc.files.{trash,restore,purge,copyInto,moveInto,summary}(paths[, dest])`.
    pub(crate) fn files_batch(&mut self, method: &str, args: &[Value]) -> Result<Value, u32> {
        let Some(Value::List(items)) = args.first() else {
            return Err(ERR_SVC_SHAPE);
        };
        let paths = items
            .iter()
            .map(|item| str_of(item).map(String::from))
            .collect::<Option<Vec<String>>>()
            .ok_or(ERR_SVC_SHAPE)?;
        if method == "summary" {
            return self.files_summary(&paths);
        }
        let method = Method::from_name(method).ok_or(ERR_SVC_UNKNOWN)?;
        let dest =
            if method.has_dest() { args.get(1).and_then(str_of).ok_or(ERR_SVC_SHAPE)? } else { "" };
        // Once per run, never per op: a count after this batch must not answer from before it.
        self.invalidate_readdir_cache();
        let link = self.files_link()?;
        let batch = match run(&link, method, &paths, dest) {
            Ok(batch) => batch,
            Err(ERR_SVC_UNAVAILABLE) => {
                let mut line = String::from("apphost: dsl svc files.");
                line.push_str(method.name());
                line.push_str(" FAIL (vfsd unreachable)");
                raw_marker(&line);
                return Err(ERR_SVC_UNAVAILABLE);
            }
            Err(code) => return Err(code),
        };
        let Batch { done, failed, paths } = batch;
        let mut line = String::from("apphost: dsl svc files.");
        line.push_str(method.name());
        let _ = core::fmt::write(&mut line, format_args!(" ok (done={done} failed={failed})"));
        raw_marker(&line);
        Ok(record([
            (self.batch.done, Value::Int(i64::from(done))),
            (self.batch.failed, Value::Int(i64::from(failed))),
            (self.batch.paths, Value::List(paths.into_iter().map(Value::Str).collect())),
        ]))
    }

    /// The properties of a selection: one `OP_STAT` per item (at most `BATCH_MAX`), a miss
    /// skipped. Reads only — no cache to drop, no marker.
    fn files_summary(&self, paths: &[String]) -> Result<Value, u32> {
        let (items, _) = split_batch(paths);
        let mut found: Vec<(&str, FileKind, u64)> = Vec::new();
        if !items.is_empty() {
            let link = self.files_link()?;
            for path in items.iter().filter(|p| !p.is_empty() && p.len() <= MAX_PATH_LEN) {
                if let Some((kind, size)) = op_stat(&link, path)? {
                    found.push((path.rsplit('/').next().unwrap_or(path), kind, size));
                }
            }
        }
        let empty = found.is_empty();
        let text = |s: String| if empty { String::new() } else { s };
        let name = if found.len() == 1 { found[0].0 } else { "" };
        let kind = match found.first() {
            Some(first) if found.iter().all(|f| f.1 == first.1) => first.1.label(),
            _ => "",
        };
        let files = || found.iter().filter(|f| f.1 == FileKind::File);
        let total = files().fold(0u64, |sum, f| sum.saturating_add(f.2));
        let any_file = files().next().is_some();
        let size_text = format_size(total, if any_file { FileKind::File } else { FileKind::Dir });
        let newest = files().max_by_key(|f| stub_date_key(f.0, f.1));
        let oldest = files().min_by_key(|f| stub_date_key(f.0, f.1));
        let date_of = |f: Option<&(&str, FileKind, u64)>| {
            f.map_or_else(|| String::from("-"), |f| stub_date(f.0, f.1))
        };
        Ok(record([
            (self.batch.count, Value::Int(found.len() as i64)),
            (self.name_sym, Value::Str(String::from(name))),
            (self.kind_sym, Value::Str(String::from(kind))),
            (self.size_text_sym, Value::Str(text(size_text))),
            (self.date_sym, Value::Str(text(date_of(newest)))),
            (self.batch.oldest, Value::Str(text(date_of(oldest)))),
        ]))
    }
}
