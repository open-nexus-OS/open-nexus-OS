// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the DSL's list and text builtins in expression position (`ir.md`, RFC-0133) —
//! `tail`/`skip`/`take` slice a list, `len` counts a list or a text, `contains`/`without` are a
//! selection's membership and removal, `mru` puts a text first in a recent list, `matches` is the
//! platform's one search fold (app-host's file-name filter calls [`text_matches`] too). Two
//! operands each, no lambdas; out-of-range counts degrade to empty or whole, a wrong type is
//! `TypeMismatch`. Total: every op is linear in its operands.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (the semantics are the IR contract, `ir.md`)
//! TEST_COVERAGE: unit tests below; the conformance corpus pins the reducer side

use crate::reduce::{eval, EvalCtx};
use crate::store::Value;
use crate::RtError;
use alloc::string::String;
use nexus_dsl_ir::ui_ir_capnp as ir;

/// The longest text `mru` keeps (characters): five recent searches stay well inside the
/// 2048-byte durable snapshot (`state.md`, `@persist`).
pub const MRU_TEXT_MAX: usize = 48;

/// Does `query` (blanks around it ignored) occur in `text`, ASCII case folded? An empty query
/// matches every text. ASCII on purpose: there is no locale-aware casing here, and a half-right
/// Unicode fold would be worse than an honest one ("Ü" finds "Ü"). Allocation-free.
#[must_use]
pub fn text_matches(text: &str, query: &str) -> bool {
    let needle = query.trim().as_bytes();
    if needle.is_empty() {
        return true;
    }
    let hay = text.as_bytes();
    needle.len() <= hay.len() && hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// Are two recent-list entries the same search — ASCII case and surrounding blanks ignored?
fn same_search(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// `text` trimmed and cut to [`MRU_TEXT_MAX`] characters.
fn mru_text(text: &str) -> String {
    text.trim().chars().take(MRU_TEXT_MAX).collect()
}

/// `mru(list, text)`: the text first, the entries equal to it dropped; a blank text returns the
/// list unchanged. Entries that are not texts are kept as they are.
fn mru(items: alloc::vec::Vec<Value>, text: &str) -> alloc::vec::Vec<Value> {
    let first = mru_text(text);
    if first.is_empty() {
        return items;
    }
    let mut out = alloc::vec::Vec::with_capacity(items.len() + 1);
    out.push(Value::Str(first.clone()));
    out.extend(items.into_iter().filter(|v| !matches!(v, Value::Str(s) if same_search(s, &first))));
    out
}

/// A count operand: negative counts as 0.
fn count(v: Value) -> Result<usize, RtError> {
    match v {
        Value::Int(i) => Ok(i.max(0) as usize),
        _ => Err(RtError::TypeMismatch),
    }
}

/// A text operand.
fn text(v: Value) -> Result<String, RtError> {
    match v {
        Value::Str(s) => Ok(s),
        _ => Err(RtError::TypeMismatch),
    }
}

/// Evaluates one list op.
pub(crate) fn eval_list_op(
    ctx: &mut EvalCtx<'_>,
    lop: ir::list_op_expr::Reader<'_>,
) -> Result<Value, RtError> {
    use ir::ListOpKind as K;
    let op = lop.get_op().map_err(|_| RtError::Malformed)?;
    let base = eval(ctx, lop.get_base().map_err(|_| RtError::Malformed)?)?;
    // `len` keeps a zero literal in `arg` only for the IR's shape.
    if op == K::Len {
        return match base {
            Value::List(items) => Ok(Value::Int(items.len() as i64)),
            Value::Str(text) => Ok(Value::Int(text.chars().count() as i64)),
            _ => Err(RtError::TypeMismatch),
        };
    }
    let arg = eval(ctx, lop.get_arg().map_err(|_| RtError::Malformed)?)?;
    // `matches` reads two texts; every other op a list first.
    if op == K::Matches {
        return Ok(Value::Bool(text_matches(&text(base)?, &text(arg)?)));
    }
    let Value::List(mut items) = base else { return Err(RtError::TypeMismatch) };
    match op {
        // tail(list, n): keep the last n — the store window that bounds a paged transcript.
        K::Tail => {
            let n = count(arg)?;
            if items.len() > n {
                items.drain(0..items.len() - n);
            }
            Ok(Value::List(items))
        }
        // skip/take: the launcher pager's page slices; an n past the end is empty / whole.
        K::Skip => {
            let n = count(arg)?;
            items.drain(0..n.min(items.len()));
            Ok(Value::List(items))
        }
        K::Take => {
            items.truncate(count(arg)?);
            Ok(Value::List(items))
        }
        // contains/without: a selection's membership and its removal, by value equality.
        K::Contains => Ok(Value::Bool(items.contains(&arg))),
        K::Without => {
            items.retain(|v| *v != arg);
            Ok(Value::List(items))
        }
        K::Mru => Ok(Value::List(mru(items, &text(arg)?))),
        // map/filter/findFirst/removeWhere need lambdas the surface has not got.
        _ => Err(RtError::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn s(t: &str) -> Value {
        Value::Str(t.into())
    }

    #[test]
    fn matches_is_an_ascii_folded_substring_and_an_empty_query_matches() {
        assert!(text_matches("Verbindungen", ""));
        assert!(text_matches("Verbindungen", "   "));
        assert!(text_matches("Verbindungen", "BIND"));
        assert!(text_matches("Verbindungen", " bind "), "blanks around the query are ignored");
        assert!(!text_matches("Ton", "Töne"));
        assert!(!text_matches("ab", "abc"));
    }

    #[test]
    fn mru_puts_the_text_first_once() {
        let got = mru(vec![s("Bluetooth"), s("Akku"), s("akku "), s("WLAN")], " AKKU ");
        assert_eq!(got, vec![s("AKKU"), s("Bluetooth"), s("WLAN")]);
        assert_eq!(mru(vec![s("a")], "  "), vec![s("a")], "a blank text changes nothing");
        let long = "x".repeat(80);
        assert_eq!(mru(vec![], &long), vec![s(&"x".repeat(MRU_TEXT_MAX))]);
    }

    #[test]
    fn a_non_text_recent_entry_is_kept_not_compared() {
        assert_eq!(mru(vec![Value::Int(3)], "a"), vec![s("a"), Value::Int(3)]);
    }
}
