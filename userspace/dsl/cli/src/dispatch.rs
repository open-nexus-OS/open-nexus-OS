// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! `--dispatch` of `nx-dsl render`: one event with its arguments, written on the command line —
//! simple ones as they are (`Goto:personal`), a host event's lists and records in the value text of
//! the transcripts, with the records' fields by NAME (`Changed=List[Record{medium:Str("wlan")}]`).

use nexus_dsl_runtime::svc::parse_value;
use nexus_dsl_runtime::Value;
use nexus_theme_tokens::Tokens;

/// Dispatches `Case[:arg,…]` or `Case=value`: the case is looked up across the program's event
/// types (it must name exactly one). An `arg` is `true`/`false`, an integer, a decimal (a
/// fixed-point `Fx`), a quoted string (`'1'`), or else a string.
pub(crate) fn dispatch_spec(
    view: &mut nexus_dsl_runtime::View<'_>,
    tokens: &dyn Tokens,
    device: &dyn nexus_dsl_runtime::DeviceEnv,
    locale: &dyn nexus_dsl_runtime::LocaleSource,
    spec: &str,
) -> Result<(), String> {
    let at = spec.find([':', '=']).unwrap_or(spec.len());
    let (case, rest) = spec.split_at(at);
    let found = view.runtime().event_cases_named(case);
    let &[(event, index)] = found.as_slice() else {
        return Err(format!("names {} event cases (needs exactly one)", found.len()));
    };
    let payload = match rest.strip_prefix('=') {
        Some(values) => typed(values, view.runtime().symbols())
            .ok_or_else(|| String::from("the text after `=` is no value"))?,
        None => {
            rest.trim_start_matches(':').split(',').filter(|a| !a.is_empty()).map(arg).collect()
        }
    };
    view.dispatch(tokens, device, locale, &mut nexus_dsl_runtime::NoIo, event, index, payload)
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

fn arg(a: &str) -> Value {
    match a {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        // A quoted argument is a string whatever it looks like (`Digit:1.0,'1'`).
        _ if a.len() >= 2 && (a.starts_with('\'') && a.ends_with('\'')) => {
            Value::Str(a[1..a.len() - 1].into())
        }
        _ => match (a.parse::<i64>(), a.parse::<f64>()) {
            (Ok(i), _) => Value::Int(i),
            (_, Ok(f)) if a.contains('.') => Value::Fx((f * 4_294_967_296.0) as i64),
            _ => Value::Str(a.into()),
        },
    }
}

/// The arguments of one event as transcript values, `value,value,…`.
fn typed(values: &str, symbols: &[String]) -> Option<Vec<Value>> {
    let Value::List(mut args) = parse_value(&format!("List[{}]", numbered(values, symbols)))?
    else {
        return None;
    };
    args.iter_mut().for_each(sort_fields);
    Some(args)
}

/// `values` with each record field's name as the number of its symbol. A name the program never
/// uses gets a number no symbol has: like on the device, nothing reads that field.
fn numbered(values: &str, symbols: &[String]) -> String {
    let mut out = String::new();
    let mut rest = values;
    while let Some(c) = rest.chars().next() {
        let word = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
        let taken = if c == '"' {
            // A string: to its closing quote, an escaped one is part of it.
            let mut escaped = false;
            let end = rest[1..].find(|c: char| {
                let closes = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                closes
            });
            end.map_or(rest.len(), |end| end + 2)
        } else {
            word.max(c.len_utf8())
        };
        let (now, then) = rest.split_at(taken);
        if c.is_lowercase() && then.starts_with(':') {
            let symbol = symbols.iter().position(|s| s == now);
            out.push_str(&symbol.unwrap_or(u32::MAX as usize).to_string());
        } else {
            out.push_str(now);
        }
        rest = then;
    }
    out
}

/// A record's fields are in the order of their symbols.
fn sort_fields(value: &mut Value) {
    match value {
        Value::List(items) => items.iter_mut().for_each(sort_fields),
        Value::Record(fields) => {
            fields.iter_mut().for_each(|(_, v)| sort_fields(v));
            fields.sort_by_key(|(symbol, _)| *symbol);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_written_by_its_fields_names() {
        let symbols = ["name", "known"].map(String::from);
        let text =
            r#"Str("a:\"b"),List[Record{known:Bool(true),other:Int(1),name:Str("known:x")}]"#;
        let args = typed(text, &symbols).expect("values");
        let fields = vec![
            (0, Value::Str("known:x".into())),
            (1, Value::Bool(true)),
            (u32::MAX, Value::Int(1)),
        ];
        let list = Value::List(vec![Value::Record(fields)]);
        assert_eq!(args, vec![Value::Str("a:\"b".into()), list]);
        assert!(typed("List[", &symbols).is_none());
    }
}
