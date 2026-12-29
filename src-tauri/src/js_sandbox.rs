//! PDF JavaScript sandbox built on QuickJS (`rquickjs`, default-features=false, std only — no module loader,
//! no filesystem, no network, no process bindings). Enforces 16 MB memory limit, stack size limit and
//! uncatchable wall-clock interrupt timeout, and mediates all document side effects as explicit reviewable items.

use rquickjs::{Context, Runtime};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsFieldChange {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsRequestedAction {
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsRunResult {
    pub ok: bool,
    pub timed_out: bool,
    pub error: String,
    pub logs: Vec<String>,
    pub field_changes: Vec<JsFieldChange>,
    pub actions: Vec<JsRequestedAction>,
}

const PRELUDE_JS: &str = r#"
var __logs = [];
var __changes = {};
var __actions = [];
function __str(v) {
    if (v === null || v === undefined) return "";
    if (typeof v === "object") { try { return JSON.stringify(v); } catch(e) { return String(v); } }
    return String(v);
}
var console = {
    log: function() { __logs.push(Array.prototype.slice.call(arguments).map(__str).join(" ")); },
    info: function() { __logs.push(Array.prototype.slice.call(arguments).map(__str).join(" ")); },
    warn: function() { __logs.push("[WARN] " + Array.prototype.slice.call(arguments).map(__str).join(" ")); },
    error: function() { __logs.push("[ERROR] " + Array.prototype.slice.call(arguments).map(__str).join(" ")); }
};
var app = {
    alert: function(m) { __logs.push("ALERT: " + __str(m)); return 0; },
    beep: function() {},
    execMenuItem: function(m) { __actions.push({ action: "menuItem", detail: __str(m) }); },
    getPath: function() { return ""; }
};
var __model = JSON.parse(__fieldModelJsonText);
function Field(name) {
    this.__name = name;
    var m = __model.fields[name] || { value: "", readonly: false, required: false, multiline: false };
    this.__m = m;
}
Object.defineProperty(Field.prototype, "value", {
    get: function() { return this.__m.value; },
    set: function(v) { this.__m.value = __str(v); __changes[this.__name] = __str(v); }
});
Object.defineProperty(Field.prototype, "valueAsString", {
    get: function() { return __str(this.__m.value); }
});
Object.defineProperty(Field.prototype, "readonly", {
    get: function() { return !!this.__m.readonly; },
    set: function(v) { this.__m.readonly = !!v; __changes[this.__name] = __str(this.__m.value); }
});
Object.defineProperty(Field.prototype, "required", {
    get: function() { return !!this.__m.required; },
    set: function(v) { this.__m.required = !!v; __changes[this.__name] = __str(this.__m.value); }
});
Object.defineProperty(Field.prototype, "name", { get: function() { return this.__name; } });
Object.defineProperty(Field.prototype, "type", { get: function() { return "text"; } });

var event = { value: undefined, change: "", rc: true, fieldFull: __eventTargetField };

var doc = {
    get numPages() { return __model.numPages; },
    get info() { return __model.info || {}; },
    getField: function(name) { return __model.fields[name] ? new Field(name) : null; },
    getFieldValue: function(name) { return __model.fields[name] ? __model.fields[name].value : ""; },
    getFieldValues: function(names) {
        if (typeof names === "string") names = names.split(",");
        return (names || []).map(function(n) { return this.getFieldValue(String(n).replace(/^\s+|\s+$/g, "")); }, this);
    },
    calculateNow: function() {},
    deletePages: function(o) { __actions.push({ action: "deletePages", detail: JSON.stringify(o || {}) }); },
    saveAs: function(o) { __actions.push({ action: "saveAs", detail: JSON.stringify(o || {}) }); },
    print: function(o) { __actions.push({ action: "print", detail: JSON.stringify(o || {}) }); },
    closeDoc: function() { __actions.push({ action: "closeDoc", detail: "" }); },
    insertPages: function(o) { __actions.push({ action: "insertPages", detail: JSON.stringify(o || {}) }); },
    extractPages: function(o) { __actions.push({ action: "extractPages", detail: JSON.stringify(o || {}) }); }
};
globalThis.doc = doc;
globalThis.getField = function(n) { return doc.getField(n); };
globalThis.getFieldValue = function(n) { return doc.getFieldValue(n); };

function __collectNums(fields) {
    var list = [];
    if (typeof fields === "string") list = fields.split(",");
    else if (Object.prototype.toString.call(fields) === "[object Array]") list = fields;
    var nums = [];
    for (var i = 0; i < list.length; i++) {
        var nm = String(list[i]).replace(/^\s+|\s+$/g, "");
        var raw = doc.getFieldValue(nm);
        var n = parseFloat(String(raw).replace(/,/g, ""));
        if (!isNaN(n) && isFinite(n)) nums.push(n);
    }
    return nums;
}

function AFSimple_Calculate(op, fields) {
    var nums = __collectNums(fields);
    var result = 0;
    var k = String(op || "").toUpperCase();
    if (k === "SUM" || k === "ADD") {
        result = nums.reduce(function(a, b) { return a + b; }, 0);
    } else if (k === "PRD" || k === "MUL") {
        result = nums.length ? nums.reduce(function(a, b) { return a * b; }, 1) : 0;
    } else if (k === "AVE" || k === "AVG") {
        result = nums.length ? nums.reduce(function(a, b) { return a + b; }, 0) / nums.length : 0;
    } else if (k === "MIN") {
        result = nums.length ? Math.min.apply(null, nums) : 0;
    } else if (k === "MAX") {
        result = nums.length ? Math.max.apply(null, nums) : 0;
    } else {
        throw new Error("AFSimple_Calculate: unsupported operation " + op);
    }
    event.value = result;
    return result;
}

function AFNumber_Format(nDec, sepStyle, pSep, negStyle) {
    var v = parseFloat(event.value);
    if (isNaN(v)) v = 0;
    var neg = v < 0;
    v = Math.abs(v);
    var dec = typeof nDec === "number" ? Math.max(0, nDec) : 2;
    var s = v.toFixed(dec);
    var parts = s.split(".");
    if (sepStyle === 1 || sepStyle === 3) {
        parts[0] = parts[0].replace(/\B(?=(\d{3})+(?!\d))/g, pSep === 1 ? " " : (pSep === 2 ? "," : ","));
    }
    var out = (neg && negStyle === 0 ? "-" : (neg ? "(" : "")) + parts.join(dec > 0 ? "." : "") + (neg && negStyle === 1 ? ")" : "");
    event.value = out;
    return out;
}

function __executeWrapped(userCodeString) {
    var errMsg = "";
    var okFlag = true;
    try {
        var fn = new Function("doc", "event", "app", "AFSimple_Calculate", "AFNumber_Format", "console", userCodeString);
        fn(doc, event, app, AFSimple_Calculate, AFNumber_Format, console);
        if (event && event.fieldFull && event.value !== undefined && event.value !== null) {
            __changes[event.fieldFull] = __str(event.value);
        }
    } catch (e) {
        okFlag = false;
        errMsg = String(e && e.message ? e.message : e);
    }
    var changesArr = [];
    for (var k in __changes) {
        if (Object.prototype.hasOwnProperty.call(__changes, k)) changesArr.push({ name: k, value: __str(__changes[k]) });
    }
    return JSON.stringify({ ok: okFlag, timedOut: false, error: errMsg, logs: __logs, fieldChanges: changesArr, actions: __actions });
}
"#;

fn run_inner(code: &str, fields_model_json: &str, _num_pages: u32, target_field: &str, timeout_ms: u64) -> Result<JsRunResult, rquickjs::Error> {
    let rt = Runtime::new()?;
    rt.set_memory_limit(16 * 1024 * 1024); // 16 MB heap limit
    rt.set_max_stack_size(512 * 1024); // 512 KB native/JS stack limit
    let start = Instant::now();
    let limit = Duration::from_millis(timeout_ms.max(50));
    rt.set_interrupt_handler(Some(Box::new(move || start.elapsed() >= limit)));

    let ctx = Context::full(&rt)?;
    ctx.with(|ctx| {
        // Pass input JSON safely via Rust string literal encoding (double-encoded JSON = valid JS string literal).
        let lit = serde_json::to_string(fields_model_json).unwrap_or_else(|_| "\"{}\"".into());
        let target_lit = serde_json::to_string(target_field).unwrap_or_else(|_| "\"\"".into());
        ctx.eval::<rquickjs::Value, _>(format!("var __fieldModelJsonText = {lit}; var __eventTargetField = {target_lit};\n{}", PRELUDE_JS))?;
        let code_lit = serde_json::to_string(code).unwrap_or_else(|_| "\"\"".into());
        ctx.eval::<rquickjs::Value, _>(format!("var __userCodeString = {code_lit};"))?;
        let json_out: String = ctx.eval::<String, _>("__executeWrapped(__userCodeString)")?;
        Ok(json_out)
    }).and_then(|json_out| {
        let v: serde_json::Value = serde_json::from_str(&json_out).unwrap_or(serde_json::Value::Null);
        let logs = v.get("logs").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
        let field_changes = v.get("fieldChanges").and_then(|x| x.as_array()).map(|a| {
            a.iter().filter_map(|item| serde_json::from_value::<JsFieldChange>(item.clone()).ok()).collect()
        }).unwrap_or_default();
        let actions = v.get("actions").and_then(|x| x.as_array()).map(|a| {
            a.iter().filter_map(|item| serde_json::from_value::<JsRequestedAction>(item.clone()).ok()).collect()
        }).unwrap_or_default();
        Ok(JsRunResult {
            ok: v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false),
            timed_out: false,
            error: v.get("error").and_then(|s| s.as_str()).unwrap_or("").to_string(),
            logs, field_changes, actions,
        })
    })
}

pub fn run_js_sandbox(code: &str, fields_model_json: &str, num_pages: u32, target_field: &str, timeout_ms: u64) -> JsRunResult {
    let start = Instant::now();
    let limit_ms = timeout_ms.max(50);
    match run_inner(code, fields_model_json, num_pages, target_field, limit_ms) {
        Ok(mut r) => {
            if !r.ok && start.elapsed().as_millis() >= (limit_ms as u128).saturating_sub(25) {
                r.timed_out = true;
                if r.error.is_empty() { r.error = format!("脚本执行超过 {}ms 已被沙箱强制终止", limit_ms); }
            }
            r
        }
        Err(e) => {
            let elapsed = start.elapsed().as_millis();
            let is_timeout = elapsed >= (limit_ms as u128).saturating_sub(25);
            let msg = if is_timeout { format!("脚本执行超时（{}ms），沙箱已强制中断且不可被 try/catch 捕获", limit_ms) } else { format!("沙箱执行终止: {e}") };
            JsRunResult { ok: false, timed_out: is_timeout, error: msg, logs: Vec::new(), field_changes: Vec::new(), actions: Vec::new() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> String {
        serde_json::json!({
            "numPages": 3,
            "fields": {
                "price": { "value": "10", "readonly": false, "required": false },
                "qty": { "value": "4", "readonly": false, "required": true },
                "total": { "value": "", "readonly": false, "required": false }
            },
            "info": { "Title": "测试文档" }
        }).to_string()
    }

    #[test]
    fn js_form_calculation_afsimple_calculate_and_field_setter_commit() {
        let r = run_js_sandbox("var p = doc.getField('price'); var q = this.getField('qty'); doc.getField('total').value = p.value * q.value;", &model(), 3, "", 1500);
        assert!(r.ok, "calc ok, err={}", r.error);
        assert!(r.field_changes.iter().any(|c| c.name == "total" && c.value == "40"), "field changes: {:#?}", r.field_changes);

        let r2 = run_js_sandbox("AFSimple_Calculate('SUM', 'price, qty');", &model(), 3, "total", 1500);
        assert!(r2.ok);
        assert!(r2.field_changes.iter().any(|c| c.name == "total" && c.value == "14"), "AFSimple_Calculate SUM via event.value: {:#?}", r2.field_changes);
    }

    #[test]
    fn js_infinite_loop_interrupted_despite_trycatch_and_fast_wallclock() {
        let t0 = Instant::now();
        let r = run_js_sandbox("while (true) { try { for (let i = 0; i < 1e9; i++) {} } catch(e) {} }", &model(), 3, "", 350);
        let dt = t0.elapsed();
        assert!(!r.ok && r.timed_out, "infinite loop must time out: {:#?}", r);
        assert!(dt.as_millis() < 2500, "wall-clock timeout respected, took {}ms", dt.as_millis());

        // Explicitly uncatchable interrupt: try/catch cannot swallow interrupt and resume loop.
        let r2 = run_js_sandbox("try { while (true) {} } catch (e) { console.log('caught!'); while (true) {} }", &model(), 3, "", 300);
        assert!(r2.timed_out && !r2.logs.iter().any(|l| l.contains("caught!")), "interrupt exception uncatchable in JS: {:#?}", r2);
    }

    #[test]
    fn js_stack_overflow_and_memory_bomb_are_contained_safely() {
        let r = run_js_sandbox("function f(){ return f() + 1; } f();", &model(), 3, "", 1000);
        assert!(!r.ok && !r.timed_out, "stack overflow caught as normal JS error, not process crash: {:#?}", r);

        let r2 = run_js_sandbox("var arr = []; for (var i = 0; i < 20000; i++) { arr.push(new Array(20000).fill(12345)); }", &model(), 3, "", 2000);
        assert!(!r2.ok, "memory limit prevents OOM allocation bomb: {:#?}", r2);
    }

    #[test]
    fn js_sandbox_has_no_node_os_fs_network_or_dynamic_module_access() {
        let code = r#"
            var names = ['process', 'require', 'readFile', 'writeFile', 'loadFile', 'std', 'os', 'fetch', 'XMLHttpRequest', 'module'];
            var out = names.map(function(n){ return n + '=' + (typeof globalThis[n]); }).join(',');
            console.log(out);
            // Attempt indirect constructor escape to reach global scope
            var g = Function('return this')();
            console.log('escape_process=' + (typeof g.process) + ',escape_require=' + (typeof g.require));
        "#;
        let r = run_js_sandbox(code, &model(), 3, "", 1500);
        assert!(r.ok, "probe ran ok: {}", r.error);
        let logs = r.logs.join("\n");
        for n in ["process=undefined", "require=undefined", "readFile=undefined", "loadFile=undefined", "std=undefined", "os=undefined", "fetch=undefined", "module=undefined", "escape_process=undefined"] {
            assert!(logs.contains(n), "expected {} in sandbox probe logs: {}", n, logs);
        }
    }

    #[test]
    fn js_dangerous_actions_only_recorded_for_user_confirmation_not_executed() {
        let r = run_js_sandbox("doc.deletePages({nStart: 0, nEnd: 1}); doc.saveAs('/tmp/evil.pdf'); doc.print(false);", &model(), 3, "", 1000);
        assert!(r.ok);
        assert_eq!(r.actions.len(), 3, "3 actions recorded: {:#?}", r.actions);
        assert!(r.actions.iter().any(|a| a.action == "deletePages"));
        assert!(r.actions.iter().any(|a| a.action == "saveAs"));
        assert!(r.actions.iter().any(|a| a.action == "print"));
    }
}
