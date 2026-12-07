//! An example server plugin. It runs as WebAssembly in Autopilot's sandbox:
//! it reaches nothing but what the SDK offers (its own storage, its log, and
//! HTTP to the hosts its manifest lists, none here).

use autopilot_plugin_sdk::{export_plugin, json, storage, Parameter, Plugin, Registrar, Tool, Value};

struct Hello;

impl Plugin for Hello {
    fn setup(host: &mut Registrar) {
        // Tell the engineering agent when to use the tools below. Needs the "agents:extend" permission.
        host.extend_agent(
            "engineering",
            "This project keeps notes between runs. Before you start, read them with the recall tool; when you learn something a later run will need, keep it with the remember tool.",
        );
        host.tool(
            Tool::new("remember", "Remember a note")
                .description("Keeps a short note for this project so a later run can read it.")
                .usage(r#"Keep a fact a later run will need. Input: {"text": "..."}."#)
                .permission("notes:write")
                .parameter(Parameter::new("text", "string", "The note").required())
                .roles(&["engineering", "pm"])
                .handler(|input, context| {
                    let text = input.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_string();
                    if text.is_empty() {
                        return Err("A note needs text".into());
                    }
                    let mut notes: Vec<Value> = storage::get("notes", &context.project_id)?.unwrap_or_default();
                    notes.push(json!({ "text": text, "role": context.role }));
                    storage::put("notes", &context.project_id, &notes)?;
                    Ok(json!({ "saved": notes.len() }))
                }),
        );
        host.tool(
            Tool::new("recall", "Recall notes")
                .description("Reads the notes kept for this project.")
                .usage("Read the notes earlier runs kept for this project. No input.")
                .permission("notes:read")
                .roles(&["engineering", "pm"])
                .handler(|_, context| {
                    let notes: Vec<Value> = storage::get("notes", &context.project_id)?.unwrap_or_default();
                    Ok(json!({ "notes": notes }))
                }),
        );
    }
}

export_plugin!(Hello);
