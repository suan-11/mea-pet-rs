//! This first client accepts flat, bounded, scalar tool inputs. Unsupported
//! schemas are omitted, not coerced into free-form text or executable commands.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Descriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

fn identifier(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn restricted(name: &str) -> bool {
    let key = name.to_ascii_lowercase().replace(['.', '-', '_'], "");
    key.starts_with("meapet")
        || matches!(
            key.as_str(),
            "exec"
                | "execute"
                | "command"
                | "cmd"
                | "runcommand"
                | "execcommand"
                | "executecommand"
                | "executecode"
                | "runcode"
                | "shell"
                | "shellcommand"
                | "runshell"
                | "runshellcommand"
                | "execshell"
                | "executeshell"
                | "bash"
                | "powershell"
                | "script"
                | "runscript"
                | "argv"
                | "executable"
                | "terminal"
                | "authtoken"
                | "password"
                | "authorization"
                | "apikey"
                | "secret"
                | "token"
                | "credential"
                | "cookie"
                | "privatekey"
                | "accesstoken"
                | "bearertoken"
                | "constructor"
                | "prototype"
                | "proto"
        )
}

fn scalar(kind: &str, x: &Value) -> bool {
    match kind {
        "string" => x
            .as_str()
            .is_some_and(|s| s.len() <= 16384 && !s.contains('\0')),
        "integer" => x.is_i64() || x.is_u64(),
        "number" => x.is_number(),
        "boolean" => x.is_boolean(),
        _ => false,
    }
}

fn fields(schema: &Value) -> Option<Value> {
    let root = schema.as_object()?;
    if root.get("type")? != "object"
        || root.keys().any(|k| {
            !matches!(
                k.as_str(),
                "type"
                    | "properties"
                    | "required"
                    | "additionalProperties"
                    | "$schema"
                    | "description"
                    | "title"
            )
        })
        || root
            .get("additionalProperties")
            .is_some_and(|v| !v.is_boolean())
    {
        return None;
    }
    let mut properties = serde_json::Map::new();
    if let Some(input) = root.get("properties") {
        if input.as_object()?.len() > 24 {
            return None;
        }
        for (name, spec) in input.as_object()? {
            if !identifier(name) || restricted(name) {
                return None;
            }
            let kind = spec.get("type")?.as_str()?;
            if !matches!(kind, "integer" | "number" | "string" | "boolean") {
                return None;
            }
            let mut field = json!({"type":kind});
            for (key, value) in spec.as_object()? {
                match key.as_str() {
                    "type" | "title" | "default" | "examples" | "$comment" => continue,
                    "description" if value.as_str()?.len() <= 512 => (),
                    "enum"
                        if !value.as_array()?.is_empty()
                            && value.as_array()?.len() <= 64
                            && value.as_array()?.iter().all(|v| scalar(kind, v)) =>
                    {
                        ()
                    }
                    "minimum" | "maximum"
                        if matches!(kind, "integer" | "number") && value.is_number() =>
                    {
                        ()
                    }
                    "minLength" | "maxLength" if kind == "string" && value.is_u64() => (),
                    _ => return None,
                }
                field[key] = value.clone();
            }
            properties.insert(name.clone(), field);
        }
    }
    let required = root.get("required").cloned().unwrap_or_else(|| json!([]));
    if required.as_array()?.len() > properties.len()
        || required
            .as_array()?
            .iter()
            .any(|k| !k.as_str().is_some_and(|s| properties.contains_key(s)))
    {
        return None;
    }
    Some(
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    )
}

impl Descriptor {
    pub fn from_tool(name: &str, description: &str, schema: &Value) -> Option<Self> {
        if !identifier(name)
            || restricted(name)
            || description.len() > 1024
            || schema.to_string().len() > 8192
        {
            return None;
        }
        let input_schema = fields(schema)?;
        if input_schema.to_string().len() > 8192 {
            return None;
        }
        Some(Self {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema,
        })
    }

    pub fn accepts(&self, arguments: &Value) -> bool {
        let Some(params) = arguments.as_object() else {
            return false;
        };
        let s = &self.input_schema;
        if params.len() > 24
            || arguments.to_string().len() > 16384
            || s["required"].as_array().is_none_or(|required| {
                required
                    .iter()
                    .any(|k| k.as_str().is_none_or(|k| !params.contains_key(k)))
            })
        {
            return false;
        }
        params.iter().all(|(key, v)| {
            let field = &s["properties"][key];
            scalar(field["type"].as_str().unwrap_or(""), v)
                && field["enum"].as_array().is_none_or(|a| a.contains(v))
                && v.as_f64().is_none_or(|n| {
                    field["minimum"].as_f64().is_none_or(|m| n >= m)
                        && field["maximum"].as_f64().is_none_or(|m| n <= m)
                })
                && v.as_str().is_none_or(|s| {
                    let len = s.chars().count() as u64;
                    field["minLength"].as_u64().is_none_or(|n| len >= n)
                        && field["maxLength"].as_u64().is_none_or(|n| len <= n)
                })
        })
    }
}
