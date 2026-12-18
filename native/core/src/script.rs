//! Bounded control-flow script engine for `batch.script` (G11).
//!
//! Pure, host-agnostic execution over a caller-supplied `dispatch` callback:
//! supports sequential `call` operations with `$var` interpolation and `saveAs`,
//! `if` conditional branches, and bounded `repeat` loops while enforcing the
//! same limits and error model as `batch.run`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::error::{ErrorCode, RpcError};

/// Host ceiling on steps/calls in one `batch.script` (never clamped upward).
pub const BATCH_MAX_STEPS: usize = 32;
/// Maximum block nesting depth (`if` / `repeat`) permitted in a script.
pub const SCRIPT_MAX_DEPTH: usize = 4;
/// Upper bound on total op evaluations (including skipped/empty control flow) per script run.
const SCRIPT_MAX_OP_EVALS: usize = 1024;
/// Maximum byte length of a variable identifier (`saveAs` / `$ident`).
const MAX_IDENT_LEN: usize = 64;

const STAGE: &str = "batch.script";

fn bad(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, STAGE, message)
}

fn too_many_steps(message: impl Into<String>, had_side_effects: bool) -> RpcError {
    let err = RpcError::new(ErrorCode::ResourceLimit, STAGE, message).reason("tooManySteps");
    if had_side_effects {
        err.effect("unknown")
    } else {
        err
    }
}

#[derive(Debug, Clone)]
enum ScriptOp {
    Call {
        method: String,
        params: Value,
        save_as: Option<String>,
    },
    If {
        var: VarPath,
        cond: IfCondition,
        then_ops: Vec<ScriptOp>,
        else_ops: Vec<ScriptOp>,
    },
    Repeat {
        times: u64,
        steps: Vec<ScriptOp>,
    },
}

#[derive(Debug, Clone)]
enum IfCondition {
    Equals(Value),
    Exists(bool),
    Truthy(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VarPath {
    ident: String,
    segments: Vec<String>,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn validate_ident(name: &str) -> Result<(), RpcError> {
    let b = name.as_bytes();
    if b.is_empty()
        || b.len() > MAX_IDENT_LEN
        || !is_ident_start(b[0])
        || !b.iter().all(|&c| is_ident_cont(c))
    {
        return Err(bad("variable identifier must match [A-Za-z_][A-Za-z0-9_]*"));
    }
    Ok(())
}

/// Parses a variable path prefix starting at byte offset 0 of `s` (`ident(.segment)*`).
/// Returns the parsed path and the number of bytes consumed.
fn parse_var_path_prefix(s: &str) -> Option<(VarPath, usize)> {
    let b = s.as_bytes();
    if b.is_empty() || !is_ident_start(b[0]) {
        return None;
    }
    let mut end = 1;
    while end < b.len() && is_ident_cont(b[end]) {
        end += 1;
    }
    if end > MAX_IDENT_LEN {
        return None;
    }
    let ident = s[..end].to_string();
    let mut segments = Vec::new();
    while end < b.len() && b[end] == b'.' {
        if end + 1 >= b.len() || !is_ident_cont(b[end + 1]) {
            break;
        }
        let seg_start = end + 1;
        let mut seg_end = seg_start + 1;
        while seg_end < b.len() && is_ident_cont(b[seg_end]) {
            seg_end += 1;
        }
        segments.push(s[seg_start..seg_end].to_string());
        end = seg_end;
    }
    Some((VarPath { ident, segments }, end))
}

fn parse_full_var_path(s: &str) -> Result<VarPath, RpcError> {
    match parse_var_path_prefix(s) {
        Some((path, consumed)) if consumed == s.len() => Ok(path),
        _ => Err(bad(format!("invalid variable path `{s}`"))),
    }
}

fn parse_ops(arr: &[Value], depth: usize) -> Result<Vec<ScriptOp>, RpcError> {
    if depth > SCRIPT_MAX_DEPTH {
        return Err(bad(format!(
            "script nesting depth exceeds maximum of {SCRIPT_MAX_DEPTH}"
        )));
    }
    if arr.is_empty() {
        return Err(bad("steps is empty"));
    }
    if arr.len() > BATCH_MAX_STEPS {
        return Err(too_many_steps(
            format!("{} steps exceed the limit of {BATCH_MAX_STEPS}", arr.len()),
            false,
        ));
    }

    let mut parsed = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item
            .as_object()
            .ok_or_else(|| bad("every script step must be an object"))?;
        let op = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("every script step needs a string `op`"))?;
        match op {
            "call" => {
                let method = obj
                    .get("method")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad("call step needs a string `method`"))?
                    .to_string();
                let params = match obj.get("params") {
                    None | Some(Value::Null) => json!({}),
                    Some(v) if v.is_object() => v.clone(),
                    Some(_) => return Err(bad("call params must be an object")),
                };
                let save_as = match obj.get("saveAs") {
                    None => None,
                    Some(v) => {
                        let name = v.as_str().ok_or_else(|| bad("saveAs must be a string"))?;
                        validate_ident(name)?;
                        Some(name.to_string())
                    }
                };
                parsed.push(ScriptOp::Call {
                    method,
                    params,
                    save_as,
                });
            }
            "if" => {
                let var_str = obj
                    .get("var")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad("if step needs a string `var`"))?;
                let var = parse_full_var_path(var_str)?;
                let has_equals = obj.contains_key("equals");
                let has_exists = obj.contains_key("exists");
                let has_truthy = obj.contains_key("truthy");
                let cond_count =
                    usize::from(has_equals) + usize::from(has_exists) + usize::from(has_truthy);
                if cond_count > 1 {
                    return Err(bad(
                        "if step accepts at most one of `equals`, `exists`, or `truthy`",
                    ));
                }
                let cond = if let Some(expected) = obj.get("equals") {
                    IfCondition::Equals(expected.clone())
                } else if let Some(v) = obj.get("exists") {
                    let b = v
                        .as_bool()
                        .ok_or_else(|| bad("if `exists` must be a boolean"))?;
                    IfCondition::Exists(b)
                } else if let Some(v) = obj.get("truthy") {
                    let b = v
                        .as_bool()
                        .ok_or_else(|| bad("if `truthy` must be a boolean"))?;
                    IfCondition::Truthy(b)
                } else {
                    IfCondition::Truthy(true)
                };
                let then_arr = obj
                    .get("then")
                    .and_then(Value::as_array)
                    .ok_or_else(|| bad("if step needs a `then` array"))?;
                if then_arr.is_empty() {
                    return Err(bad("if `then` must not be empty"));
                }
                let then_ops = parse_ops(then_arr, depth + 1)?;
                let else_ops = match obj.get("else") {
                    None => Vec::new(),
                    Some(v) => {
                        let else_arr = v
                            .as_array()
                            .ok_or_else(|| bad("if `else` must be an array"))?;
                        if else_arr.is_empty() {
                            return Err(bad("if `else` must not be empty"));
                        }
                        parse_ops(else_arr, depth + 1)?
                    }
                };
                parsed.push(ScriptOp::If {
                    var,
                    cond,
                    then_ops,
                    else_ops,
                });
            }
            "repeat" => {
                let times = obj
                    .get("times")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| bad("repeat `times` must be a non-negative integer"))?;
                if times > BATCH_MAX_STEPS as u64 {
                    return Err(too_many_steps(
                        format!("repeat times {times} exceeds the limit of {BATCH_MAX_STEPS}"),
                        false,
                    ));
                }
                let steps_arr = obj
                    .get("steps")
                    .and_then(Value::as_array)
                    .ok_or_else(|| bad("repeat step needs a `steps` array"))?;
                if steps_arr.is_empty() {
                    return Err(bad("repeat `steps` must not be empty"));
                }
                let steps = parse_ops(steps_arr, depth + 1)?;
                parsed.push(ScriptOp::Repeat { times, steps });
            }
            _ => return Err(bad(format!("unknown script op `{op}`"))),
        }
    }
    Ok(parsed)
}

/// Minimum number of `call` ops guaranteed to execute along any non-error path.
fn min_calls(ops: &[ScriptOp]) -> usize {
    let mut total = 0usize;
    for op in ops {
        let n = match op {
            ScriptOp::Call { .. } => 1,
            ScriptOp::If {
                then_ops, else_ops, ..
            } => min_calls(then_ops).min(min_calls(else_ops)),
            ScriptOp::Repeat { times, steps } => {
                let t = usize::try_from(*times).unwrap_or(usize::MAX);
                t.saturating_mul(min_calls(steps))
            }
        };
        total = total.saturating_add(n);
    }
    total
}

fn parse_array_index(seg: &str) -> Option<usize> {
    if seg == "0" || (!seg.starts_with('0') && seg.bytes().all(|b| b.is_ascii_digit())) {
        seg.parse().ok()
    } else {
        None
    }
}

fn resolve_var<'a>(vars: &'a BTreeMap<String, Value>, path: &VarPath) -> Option<&'a Value> {
    let mut cur = vars.get(&path.ident)?;
    for seg in &path.segments {
        match cur {
            Value::Object(map) => {
                cur = map.get(seg)?;
            }
            Value::Array(arr) => {
                let idx = parse_array_index(seg)?;
                cur = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

fn resolve_var_required<'a>(
    vars: &'a BTreeMap<String, Value>,
    path: &VarPath,
) -> Result<&'a Value, RpcError> {
    resolve_var(vars, path).ok_or_else(|| {
        if path.segments.is_empty() {
            bad(format!("missing variable `${}`", path.ident))
        } else {
            bad(format!(
                "missing variable path `${}.{}`",
                path.ident,
                path.segments.join(".")
            ))
        }
    })
}

fn is_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(u) = n.as_u64() {
                u != 0
            } else if let Some(f) = n.as_f64() {
                f != 0.0 && !f.is_nan()
            } else {
                false
            }
        }
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn eval_condition(vars: &BTreeMap<String, Value>, var: &VarPath, cond: &IfCondition) -> bool {
    let resolved = resolve_var(vars, var);
    match cond {
        IfCondition::Equals(expected) => match resolved {
            Some(actual) => actual == expected,
            None => false,
        },
        IfCondition::Exists(want) => resolved.is_some() == *want,
        IfCondition::Truthy(want) => is_truthy(resolved) == *want,
    }
}

fn format_embedded_primitive(val: &Value) -> Result<String, RpcError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(if *b { "true" } else { "false" }.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => Err(bad(
            "embedded variable interpolation only supports string, number, or boolean values",
        )),
    }
}

fn interpolate_string(s: &str, vars: &BTreeMap<String, Value>) -> Result<Value, RpcError> {
    if let Some(after_dollar) = s.strip_prefix('$')
        && let Some((path, consumed)) = parse_var_path_prefix(after_dollar)
        && consumed == after_dollar.len()
    {
        return resolve_var_required(vars, &path).cloned();
    }

    if !s.contains('$') {
        return Ok(Value::String(s.to_string()));
    }

    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(idx) = rest.find('$') {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 1..];
        if let Some((path, consumed)) = parse_var_path_prefix(after) {
            let val = resolve_var_required(vars, &path)?;
            out.push_str(&format_embedded_primitive(val)?);
            rest = &after[consumed..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(Value::String(out))
}

fn interpolate_value(val: &Value, vars: &BTreeMap<String, Value>) -> Result<Value, RpcError> {
    match val {
        Value::String(s) => interpolate_string(s, vars),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(interpolate_value(item, vars)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), interpolate_value(v, vars)?);
            }
            Ok(Value::Object(out))
        }
        _ => Ok(val.clone()),
    }
}

struct ExecCtx<'a, F> {
    dispatch: &'a mut F,
    limit: usize,
    stop_on_error: bool,
    max_result_bytes: usize,
    vars: BTreeMap<String, Value>,
    out: Vec<Value>,
    bytes: usize,
    executed_calls: usize,
    op_evals: usize,
    stopped_at: Option<usize>,
    halted: bool,
}

impl<'a, F> ExecCtx<'a, F>
where
    F: FnMut(&str, Value) -> Result<Value, RpcError>,
{
    fn exec_block(&mut self, ops: &[ScriptOp]) -> Result<(), RpcError> {
        for op in ops {
            if self.halted {
                return Ok(());
            }
            self.op_evals += 1;
            if self.op_evals > SCRIPT_MAX_OP_EVALS {
                return Err(too_many_steps(
                    format!("script exceeded {SCRIPT_MAX_OP_EVALS} control-flow evaluations"),
                    self.executed_calls > 0,
                ));
            }
            match op {
                ScriptOp::Call {
                    method,
                    params,
                    save_as,
                } => self.exec_call(method, params, save_as.as_deref())?,
                ScriptOp::If {
                    var,
                    cond,
                    then_ops,
                    else_ops,
                } => {
                    let branch = if eval_condition(&self.vars, var, cond) {
                        then_ops
                    } else {
                        else_ops
                    };
                    if !branch.is_empty() {
                        self.exec_block(branch)?;
                    }
                }
                ScriptOp::Repeat { times, steps } => {
                    for _ in 0..*times {
                        if self.halted {
                            break;
                        }
                        self.exec_block(steps)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn exec_call(
        &mut self,
        method: &str,
        params: &Value,
        save_as: Option<&str>,
    ) -> Result<(), RpcError> {
        if self.executed_calls >= self.limit {
            return Err(too_many_steps(
                format!("executed calls exceed the limit of {}", self.limit),
                self.executed_calls > 0,
            ));
        }
        self.executed_calls += 1;

        let r = if method == "batch.run" || method == "batch.script" {
            Err(bad("a batch cannot contain a batch").reason("nestedBatch"))
        } else if matches!(method, "host.hello" | "host.challenge" | "session.stop") {
            Err(bad("connection-level methods cannot be batched").reason("notBatchable"))
        } else {
            match interpolate_value(params, &self.vars) {
                Ok(resolved) => (self.dispatch)(method, resolved),
                Err(e) => Err(e),
            }
        };

        let idx = self.out.len();
        let (saved_val, mut entry) = match r {
            Ok(v) => {
                let mut e = json!({"ok": true, "method": method, "result": v});
                if let Some(name) = save_as {
                    e["saveAs"] = json!(name);
                }
                (Some(v), e)
            }
            Err(e) => {
                let mut err_entry = json!({"ok": false, "method": method, "error": e});
                if let Some(name) = save_as {
                    err_entry["saveAs"] = json!(name);
                }
                (None, err_entry)
            }
        };

        let entry_bytes = serde_json::to_vec(&entry).map(|b| b.len()).unwrap_or(0);
        if self.bytes.saturating_add(entry_bytes) > self.max_result_bytes {
            // The step ran; its result is dropped because the reply would not fit. Always ends the script.
            let e = RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                "batch results exceed the size limit",
            )
            .reason("batchResultTooLarge")
            .effect("unknown");
            entry = json!({"ok": false, "method": method, "error": e});
            if let Some(name) = save_as {
                entry["saveAs"] = json!(name);
            }
            self.stopped_at = Some(idx);
            self.out.push(entry);
            self.halted = true;
            return Ok(());
        }

        self.bytes += entry_bytes;
        let failed = saved_val.is_none();
        if let (Some(name), Some(val)) = (save_as, saved_val) {
            self.vars.insert(name.to_string(), val);
        }
        self.out.push(entry);
        if failed && self.stop_on_error {
            self.stopped_at = Some(idx);
            self.halted = true;
        }
        Ok(())
    }
}

/// Runs a bounded control-flow script (`batch.script`, G11) over `dispatch`.
///
/// Validates the entire script shape before dispatching any call, enforces
/// `maxSteps <= BATCH_MAX_STEPS`, max nesting depth `<= 4`, variable substitution,
/// `if` branching, bounded `repeat` loops, and total serialized step output `<= max_result_bytes`.
pub fn run_script<F>(
    params: &Value,
    max_result_bytes: usize,
    mut dispatch: F,
) -> Result<Value, RpcError>
where
    F: FnMut(&str, Value) -> Result<Value, RpcError>,
{
    let raw_steps = params
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("steps must be an array"))?;
    let stop_on_error = match params.get("stopOnError") {
        None => true,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| bad("stopOnError must be a boolean"))?,
    };
    let limit = match params.get("maxSteps") {
        None => BATCH_MAX_STEPS,
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => usize::try_from(n)
                .unwrap_or(BATCH_MAX_STEPS)
                .min(BATCH_MAX_STEPS),
            _ => return Err(bad("maxSteps must be a positive integer")),
        },
    };

    let ops = parse_ops(raw_steps, 0)?;
    let min = min_calls(&ops);
    if min > limit {
        return Err(too_many_steps(
            format!("{min} minimum steps exceed the limit of {limit}"),
            false,
        ));
    }

    let mut ctx = ExecCtx {
        dispatch: &mut dispatch,
        limit,
        stop_on_error,
        max_result_bytes,
        vars: BTreeMap::new(),
        out: Vec::new(),
        bytes: 0,
        executed_calls: 0,
        op_evals: 0,
        stopped_at: None,
        halted: false,
    };
    ctx.exec_block(&ops)?;

    Ok(json!({
        "steps": ctx.out,
        "vars": ctx.vars,
        "executedCalls": ctx.executed_calls,
        "stoppedAt": ctx.stopped_at,
        "stopOnError": stop_on_error,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const DEFAULT_BYTES: usize = 64 * 1024;

    fn call_op(method: &str, params: Value) -> Value {
        json!({"op": "call", "method": method, "params": params})
    }

    #[test]
    fn sequential_calls_save_as_and_variable_interpolation() {
        let seen = RefCell::new(Vec::<(String, Value)>::new());
        let script = json!({
            "steps": [
                {"op": "call", "method": "targets.list", "saveAs": "listed"},
                {
                    "op": "call",
                    "method": "ui.snapshot",
                    "params": {
                        "target": "$listed.targets.0.target",
                        "meta": "$listed.targets.0",
                        "count": "$listed.count",
                        "ok": "$listed.flag",
                        "label": "pick-$listed.targets.0.target-n=$listed.count-ok=$listed.flag",
                        "price": "$100"
                    },
                    "saveAs": "snap"
                },
                {
                    "op": "call",
                    "method": "input.act",
                    "params": {
                        "op": "click",
                        "elementToken": "$snap.elements.1.token"
                    }
                }
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, params| {
            seen.borrow_mut().push((method.to_string(), params.clone()));
            match method {
                "targets.list" => Ok(json!({
                    "targets": [{"target": "win-1", "title": "Editor"}],
                    "count": 42,
                    "flag": true
                })),
                "ui.snapshot" => Ok(json!({
                    "elements": [{"token": "tok-0"}, {"token": "tok-1"}]
                })),
                "input.act" => Ok(json!({"acted": true})),
                _ => unreachable!(),
            }
        })
        .unwrap();

        assert_eq!(out["executedCalls"], 3);
        assert_eq!(out["stoppedAt"], Value::Null);
        assert_eq!(out["stopOnError"], true);
        assert_eq!(out["steps"].as_array().unwrap().len(), 3);
        assert_eq!(out["steps"][0]["saveAs"], "listed");
        assert_eq!(out["steps"][1]["saveAs"], "snap");
        assert!(out["steps"][2].get("saveAs").is_none());
        assert_eq!(out["vars"]["listed"]["count"], 42);

        let calls = seen.borrow();
        assert_eq!(calls[0].0, "targets.list");
        assert_eq!(calls[0].1, json!({}));
        assert_eq!(calls[1].1["target"], "win-1");
        assert_eq!(
            calls[1].1["meta"],
            json!({"target": "win-1", "title": "Editor"})
        );
        assert_eq!(calls[1].1["count"], json!(42));
        assert_eq!(calls[1].1["ok"], json!(true));
        assert_eq!(calls[1].1["label"], "pick-win-1-n=42-ok=true");
        assert_eq!(calls[1].1["price"], "$100");
        assert_eq!(calls[2].1["elementToken"], "tok-1");
    }

    #[test]
    fn exact_vs_embedded_interpolation_and_missing_var_errors() {
        let script = json!({
            "stopOnError": false,
            "steps": [
                {"op": "call", "method": "get.data", "saveAs": "d"},
                // Exact token preserves null / object / array
                {"op": "call", "method": "echo", "params": {"n": "$d.nil", "obj": "$d.obj", "arr": "$d.arr"}},
                // Embedded object is rejected with BadRequest
                {"op": "call", "method": "echo", "params": {"s": "x-$d.obj"}},
                // Embedded null is rejected with BadRequest
                {"op": "call", "method": "echo", "params": {"s": "x-$d.nil"}},
                // Missing variable is rejected with BadRequest at batch.script
                {"op": "call", "method": "echo", "params": {"s": "$missing.field"}},
                // Out-of-bounds array index is rejected cleanly without panic
                {"op": "call", "method": "echo", "params": {"s": "$d.arr.9"}},
                // Sentence trailing dot after embedded variable keeps dot literal
                {"op": "call", "method": "echo", "params": {"s": "Hi $d.name."}}
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, params| match method {
            "get.data" => Ok(json!({
                "nil": null,
                "obj": {"a": 1},
                "arr": [10, 20],
                "name": "Alice"
            })),
            "echo" => Ok(params),
            _ => unreachable!(),
        })
        .unwrap();

        let steps = out["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 7);
        assert_eq!(steps[1]["ok"], true);
        assert_eq!(
            steps[1]["result"],
            json!({"n": null, "obj": {"a": 1}, "arr": [10, 20]})
        );
        for (idx, step) in steps.iter().enumerate().take(6).skip(2) {
            assert_eq!(step["ok"], false, "step {idx} should fail");
            assert_eq!(step["error"]["code"], "badRequest");
            assert_eq!(step["error"]["stage"], "batch.script");
        }
        assert_eq!(steps[6]["ok"], true);
        assert_eq!(steps[6]["result"], json!({"s": "Hi Alice."}));
    }

    #[test]
    fn if_branching_equals_exists_and_truthy() {
        let script = json!({
            "steps": [
                {"op": "call", "method": "probe", "saveAs": "state"},
                {
                    "op": "if",
                    "var": "state.ready",
                    "equals": true,
                    "then": [call_op("then.eq", json!({}))],
                    "else": [call_op("else.eq", json!({}))]
                },
                {
                    "op": "if",
                    "var": "state.emptyList",
                    "then": [call_op("then.truthy", json!({}))],
                    "else": [call_op("else.truthy", json!({}))]
                },
                {
                    "op": "if",
                    "var": "state.missingField",
                    "exists": false,
                    "then": [call_op("then.missing", json!({}))],
                    "else": [call_op("else.missing", json!({}))]
                },
                {
                    "op": "if",
                    "var": "state.missingField",
                    "equals": null,
                    "then": [call_op("then.missingEqNull", json!({}))],
                    "else": [call_op("else.missingEqNull", json!({}))]
                },
                {
                    "op": "if",
                    "var": "state.ready",
                    "then": [call_op("default.truthy", json!({}))]
                }
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, _| match method {
            "probe" => Ok(json!({"ready": true, "emptyList": []})),
            _ => Ok(json!({"ran": method})),
        })
        .unwrap();

        let methods: Vec<&str> = out["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["method"].as_str().unwrap())
            .collect();
        assert_eq!(
            methods,
            vec![
                "probe",
                "then.eq",
                "else.truthy",
                "then.missing",
                "else.missingEqNull",
                "default.truthy",
            ]
        );
        assert_eq!(out["executedCalls"], 6);
    }

    #[test]
    fn repeat_runs_bounded_iterations_and_supports_zero() {
        let count = RefCell::new(0usize);
        let script = json!({
            "steps": [
                {
                    "op": "repeat",
                    "times": 0,
                    "steps": [call_op("never", json!({}))]
                },
                {
                    "op": "repeat",
                    "times": 3,
                    "steps": [
                        {"op": "call", "method": "tick", "saveAs": "last"}
                    ]
                }
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, _| {
            assert_eq!(method, "tick");
            let mut c = count.borrow_mut();
            *c += 1;
            Ok(json!({"n": *c}))
        })
        .unwrap();

        assert_eq!(out["executedCalls"], 3);
        assert_eq!(out["vars"]["last"], json!({"n": 3}));
        assert_eq!(out["steps"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn stop_on_error_true_and_false_inside_loops_and_branches() {
        let script_stop = json!({
            "stopOnError": true,
            "steps": [
                call_op("ok.1", json!({})),
                {
                    "op": "repeat",
                    "times": 4,
                    "steps": [call_op("maybe.fail", json!({}))]
                },
                call_op("after", json!({}))
            ]
        });

        let calls = RefCell::new(0usize);
        let out_stop = run_script(&script_stop, DEFAULT_BYTES, |method, _| {
            let mut n = calls.borrow_mut();
            *n += 1;
            if method == "maybe.fail" && *n == 3 {
                Err(RpcError::new(ErrorCode::NotAuthorized, method, "denied"))
            } else {
                Ok(json!({"step": *n}))
            }
        })
        .unwrap();

        assert_eq!(out_stop["stopOnError"], true);
        assert_eq!(out_stop["stoppedAt"], 2);
        assert_eq!(out_stop["executedCalls"], 3);
        assert_eq!(out_stop["steps"].as_array().unwrap().len(), 3);
        assert_eq!(out_stop["steps"][2]["ok"], false);

        let script_cont = json!({
            "stopOnError": false,
            "steps": [
                call_op("ok.1", json!({})),
                call_op("fail.2", json!({})),
                call_op("ok.3", json!({}))
            ]
        });
        let out_cont = run_script(&script_cont, DEFAULT_BYTES, |method, _| {
            if method == "fail.2" {
                Err(RpcError::new(ErrorCode::Unsupported, method, "nope").reason("notCompiledIn"))
            } else {
                Ok(json!({}))
            }
        })
        .unwrap();
        assert_eq!(out_cont["stopOnError"], false);
        assert_eq!(out_cont["stoppedAt"], Value::Null);
        assert_eq!(out_cont["executedCalls"], 3);
        assert_eq!(out_cont["steps"][1]["error"]["reason"], "notCompiledIn");
        assert_eq!(out_cont["steps"][2]["ok"], true);
    }

    #[test]
    fn nested_batch_and_not_batchable_are_refused_per_step() {
        let dispatched = RefCell::new(0usize);
        let script = json!({
            "stopOnError": false,
            "steps": [
                call_op("batch.run", json!({"steps": []})),
                call_op("batch.script", json!({"steps": []})),
                call_op("host.hello", json!({})),
                call_op("host.challenge", json!({})),
                call_op("session.stop", json!({})),
                call_op("targets.list", json!({}))
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, _| {
            *dispatched.borrow_mut() += 1;
            assert_eq!(method, "targets.list");
            Ok(json!({"targets": []}))
        })
        .unwrap();

        assert_eq!(*dispatched.borrow(), 1);
        assert_eq!(out["executedCalls"], 6);
        assert_eq!(out["stoppedAt"], Value::Null);
        let steps = out["steps"].as_array().unwrap();
        assert_eq!(steps[0]["error"]["code"], "badRequest");
        assert_eq!(steps[0]["error"]["reason"], "nestedBatch");
        assert_eq!(steps[1]["error"]["code"], "badRequest");
        assert_eq!(steps[1]["error"]["reason"], "nestedBatch");
        assert_eq!(steps[2]["error"]["reason"], "notBatchable");
        assert_eq!(steps[3]["error"]["reason"], "notBatchable");
        assert_eq!(steps[4]["error"]["reason"], "notBatchable");
        assert_eq!(steps[5]["ok"], true);
    }

    #[test]
    fn too_many_steps_static_and_runtime_fuel() {
        // 33 top-level calls -> refused statically
        let dispatched = RefCell::new(0usize);
        let too_long = json!({"steps": vec![call_op("host.health", json!({})); 33]});
        let err = run_script(&too_long, DEFAULT_BYTES, |_, _| {
            *dispatched.borrow_mut() += 1;
            Ok(json!({}))
        })
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ResourceLimit);
        assert_eq!(err.reason.as_deref(), Some("tooManySteps"));
        assert_eq!(*dispatched.borrow(), 0);

        // maxSteps cannot raise ceiling past 32
        let raised = json!({"maxSteps": 100, "steps": vec![call_op("host.health", json!({})); 33]});
        let err = run_script(&raised, DEFAULT_BYTES, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("tooManySteps"));

        // maxSteps lowers ceiling statically when min_calls exceeds it
        let lowered = json!({"maxSteps": 2, "steps": vec![call_op("host.health", json!({})); 3]});
        let err = run_script(&lowered, DEFAULT_BYTES, |_, _| {
            *dispatched.borrow_mut() += 1;
            Ok(json!({}))
        })
        .unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("tooManySteps"));
        assert_eq!(*dispatched.borrow(), 0);

        // repeat times > 32 -> refused statically
        let bad_repeat = json!({
            "steps": [{"op": "repeat", "times": 33, "steps": [call_op("host.health", json!({}))]}]
        });
        let err = run_script(&bad_repeat, DEFAULT_BYTES, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(err.reason.as_deref(), Some("tooManySteps"));

        // Runtime fuel stops conditional calls inside a loop once executed_calls hits limit
        let runtime_budget = json!({
            "maxSteps": 3,
            "steps": [
                {"op": "call", "method": "seed", "saveAs": "flag"},
                {
                    "op": "repeat",
                    "times": 5,
                    "steps": [{
                        "op": "if",
                        "var": "flag",
                        "equals": true,
                        "then": [call_op("loop.call", json!({}))]
                    }]
                }
            ]
        });
        let mut seen_calls = 0usize;
        let err = run_script(&runtime_budget, DEFAULT_BYTES, |method, _| {
            seen_calls += 1;
            if method == "seed" {
                Ok(json!(true))
            } else {
                Ok(json!({}))
            }
        })
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ResourceLimit);
        assert_eq!(err.reason.as_deref(), Some("tooManySteps"));
        assert_eq!(err.effect, "unknown");
        assert_eq!(seen_calls, 3);
    }

    #[test]
    fn result_size_ceiling_ends_script_with_unknown_effect() {
        let script = json!({
            "stopOnError": false,
            "steps": [
                {"op": "call", "method": "small", "saveAs": "a"},
                {"op": "call", "method": "huge", "saveAs": "b"},
                {"op": "call", "method": "after"}
            ]
        });

        let out = run_script(&script, 220, |method, _| match method {
            "small" => Ok(json!({"x": 1})),
            "huge" => Ok(json!({"blob": "x".repeat(300)})),
            "after" => unreachable!("must stop immediately after batchResultTooLarge"),
            _ => unreachable!(),
        })
        .unwrap();

        assert_eq!(out["stoppedAt"], 1);
        assert_eq!(out["executedCalls"], 2);
        let steps = out["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["ok"], true);
        assert_eq!(steps[1]["ok"], false);
        assert_eq!(steps[1]["error"]["code"], "resourceLimit");
        assert_eq!(steps[1]["error"]["reason"], "batchResultTooLarge");
        assert_eq!(steps[1]["error"]["effect"], "unknown");
        // Dropped oversized result must not be stored in vars
        assert!(out["vars"].get("b").is_none());
        assert_eq!(out["vars"]["a"], json!({"x": 1}));
    }

    #[test]
    fn max_depth_and_malformed_inputs_fail_static_validation() {
        // Depth 4 allowed: 4 nested blocks containing a call
        let depth_4 = json!({
            "steps": [{
                "op": "if", "var": "a", "exists": false,
                "then": [{
                    "op": "repeat", "times": 1,
                    "steps": [{
                        "op": "if", "var": "b", "exists": false,
                        "then": [{
                            "op": "repeat", "times": 1,
                            "steps": [call_op("ok", json!({}))]
                        }]
                    }]
                }]
            }]
        });
        assert!(run_script(&depth_4, DEFAULT_BYTES, |_, _| Ok(json!({}))).is_ok());

        // Depth 5 rejected with BadRequest before anything runs
        let depth_5 = json!({
            "steps": [{
                "op": "if", "var": "a", "exists": false,
                "then": [{
                    "op": "repeat", "times": 1,
                    "steps": [{
                        "op": "if", "var": "b", "exists": false,
                        "then": [{
                            "op": "repeat", "times": 1,
                            "steps": [{
                                "op": "if", "var": "c", "exists": false,
                                "then": [call_op("too.deep", json!({}))]
                            }]
                        }]
                    }]
                }]
            }]
        });

        let bad_cases = [
            depth_5,
            json!({}),
            json!({"steps": []}),
            json!({"steps": "nope"}),
            json!({"steps": [call_op("x", json!({}))], "stopOnError": "yes"}),
            json!({"steps": [call_op("x", json!({}))], "maxSteps": 0}),
            json!({"steps": [call_op("x", json!({}))], "maxSteps": -1}),
            json!({"steps": [call_op("x", json!({}))], "maxSteps": 1.5}),
            json!({"steps": [{"op": "bogus"}]}),
            json!({"steps": [{"op": "call"}]}),
            json!({"steps": [{"op": "call", "method": "x", "params": [1, 2]}]}),
            json!({"steps": [{"op": "call", "method": "x", "saveAs": "bad-name"}]}),
            json!({"steps": [{"op": "call", "method": "x", "saveAs": "1bad"}]}),
            json!({"steps": [{"op": "if", "var": "$x", "then": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "if", "var": "x.", "then": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "if", "var": "x", "exists": true, "truthy": true, "then": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "if", "var": "x", "exists": "yes", "then": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "if", "var": "x", "truthy": 1, "then": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "if", "var": "x", "then": []}]}),
            json!({"steps": [{"op": "if", "var": "x", "then": [call_op("x", json!({}))], "else": []}]}),
            json!({"steps": [{"op": "repeat", "times": -1, "steps": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "repeat", "times": 1.5, "steps": [call_op("x", json!({}))]}]}),
            json!({"steps": [{"op": "repeat", "times": 2, "steps": []}]}),
        ];

        for bad_case in bad_cases {
            let mut ran = false;
            let err = run_script(&bad_case, DEFAULT_BYTES, |_, _| {
                ran = true;
                Ok(json!({}))
            })
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::BadRequest, "case: {bad_case}");
            assert_eq!(err.stage, "batch.script");
            assert!(!ran, "malformed script must not dispatch: {bad_case}");
        }
    }

    #[test]
    fn no_double_interpolation_nested_params_and_failed_save_as() {
        let script = json!({
            "stopOnError": false,
            "steps": [
                {"op": "call", "method": "get.title", "saveAs": "win"},
                {"op": "call", "method": "fail.step", "saveAs": "failedVar"},
                {
                    "op": "call",
                    "method": "echo",
                    "params": {
                        "nested": {"list": ["$win.title", "title=$win.title"]},
                        "flags": ["$win.flags.0", "$win.flags.1"]
                    }
                },
                {
                    "op": "if",
                    "var": "win.flags.1",
                    "equals": true,
                    "then": [call_op("branch.ok", json!({}))]
                }
            ]
        });

        let out = run_script(&script, DEFAULT_BYTES, |method, params| match method {
            "get.title" => Ok(json!({
                "title": "Cost is $missing and $win",
                "flags": [false, true]
            })),
            "fail.step" => Err(RpcError::new(ErrorCode::Denied, method, "refused")),
            "echo" => Ok(params),
            "branch.ok" => Ok(json!({"ok": 1})),
            _ => unreachable!(),
        })
        .unwrap();

        let steps = out["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[1]["ok"], false);
        assert_eq!(steps[1]["saveAs"], "failedVar");
        assert!(out["vars"].get("failedVar").is_none());
        assert_eq!(
            steps[2]["result"],
            json!({
                "nested": {
                    "list": ["Cost is $missing and $win", "title=Cost is $missing and $win"]
                },
                "flags": [false, true]
            })
        );
        assert_eq!(steps[3]["method"], "branch.ok");
        assert_eq!(steps[3]["ok"], true);
    }
}
