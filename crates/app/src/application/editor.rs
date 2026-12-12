//! What the server editor works on: one server's settings as core's form schema sees them.

pub use foxy_core::module::{Choice, Field, FieldKind, FormSchema, Generate, Layout, Section, When};
use serde_json::Value;

/// A server opened in the editor, or a new draft. `data` is the module document (JSON pointers from the form
/// address it), `overrides` core's `Overrides` as JSON (`null` members inherit).
#[derive(Clone, Debug, Default)]
pub struct EditorDoc {
    /// `None` for a new server or a copy that isn't saved yet.
    pub server_id: Option<String>,
    pub protocol: String,
    pub protocol_label: String,
    pub name: String,
    /// "" = My servers.
    pub group_id: String,
    pub data: Value,
    pub overrides: Value,
    /// A subscription server: no editing, only Duplicate & edit.
    pub read_only: bool,
    /// The subscription it came from (copy banner).
    pub source: Option<String>,
    /// Kept through edits and copies (ISO code).
    pub country: Option<String>,
}

/// A group in the group editor. `overrides` as in [`EditorDoc`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupDoc {
    /// `None` for a new group.
    pub id: Option<String>,
    /// "My servers": renamed, never deleted.
    pub builtin: bool,
    pub name: String,
    pub overrides: Value,
    pub auto_show: bool,
    /// `None` = only when connecting.
    pub retest_minutes: Option<u32>,
    pub switch_ms: u32,
    pub sub: Option<SubDoc>,
}

/// A subscription's editable settings and what its provider reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubDoc {
    /// The provider's logo (USUB §4.9) for the light and the dark theme: (mime, bytes), already checked by core.
    pub logo: Option<(String, Vec<u8>)>,
    pub logo_dark: Option<(String, Vec<u8>)>,
    pub url: String,
    /// The user's interval; `None` = the provider's.
    pub interval_hours: Option<u32>,
    pub provider_hours: Option<u32>,
    /// "direct", "current" or a server id.
    pub fetch_via: String,
    pub title: Option<String>,
    pub host: String,
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub expire_days: Option<i64>,
    /// Expiry date, already short ("Dec 18").
    /// Unix seconds (shown with `Strings::date`).
    pub expire_date: Option<i64>,
    pub updated_mins: Option<i64>,
    pub servers: usize,
    pub announce: Option<String>,
    pub web_page: Option<String>,
    pub support: Option<String>,
    pub last_error: Option<String>,
}

/// The outcome of testing an unsaved draft.
#[derive(Clone, Debug, PartialEq)]
pub enum DraftTest {
    /// `method`: a TCP connect or ICMP echo only says the server answers.
    Passed { ms: u32, method: foxy_core::module::LatencyMethod },
    /// Catalog id of the explanation, and the form section likely at fault.
    Failed { message: String, section: Option<String> },
}

/// JSON pointer helpers for module documents (keys come from core's forms).
pub fn get<'a>(v: &'a Value, ptr: &str) -> Option<&'a Value> {
    v.pointer(ptr).filter(|v| !v.is_null())
}

/// Sets `ptr`, creating objects (and array slots) on the way; `Value::Null` removes the member.
pub fn set(v: &mut Value, ptr: &str, value: Value) {
    let mut cur = v;
    let parts: Vec<String> = ptr.split('/').skip(1).map(|p| p.replace("~1", "/").replace("~0", "~")).collect();
    for (i, p) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        if let Ok(n) = p.parse::<usize>()
            && cur.is_array()
        {
            let a = cur.as_array_mut().expect("array");
            while a.len() <= n {
                a.push(Value::Object(Default::default()));
            }
            if last {
                a[n] = value;
                return;
            }
            cur = &mut a[n];
            continue;
        }
        if !cur.is_object() {
            *cur = Value::Object(Default::default());
        }
        let o = cur.as_object_mut().expect("object");
        if last {
            if value.is_null() {
                o.remove(p);
            } else {
                o.insert(p.clone(), value);
            }
            return;
        }
        cur = o.entry(p.clone()).or_insert(Value::Null);
    }
}

/// Whether `when` holds for `data` (`true`/`false` compare as strings, like core's forms write them).
pub fn holds(data: &Value, when: &Option<When>) -> bool {
    let Some(w) = when else { return true };
    let v = match data.pointer(w.key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    w.any_of.contains(&v.as_str())
}

/// The value as an input shows it.
pub fn text_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn set_creates_paths_and_removes_with_null() {
        let mut v = json!({});
        set(&mut v, "/stream/security/sni", json!("a"));
        set(&mut v, "/remotes", json!([]));
        set(&mut v, "/remotes/1/host", json!("h"));
        assert_eq!(v["stream"]["security"]["sni"], "a");
        assert_eq!(v["remotes"][1]["host"], "h");
        set(&mut v, "/stream/security/sni", Value::Null);
        assert!(v["stream"]["security"].get("sni").is_none());
        assert!(holds(&json!({"mux": {"enabled": true}}), &Some(When { key: "/mux/enabled", any_of: &["true"] })));
    }
}
