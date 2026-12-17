//! Hand-maintained OpenAPI 3.1 description of the API (verified against the router in tests).

use serde_json::{Value, json};

/// (method, path) of every operation; the router test iterates this list.
pub const OPERATIONS: &[(&str, &str)] = &[
    ("get", "/healthz"),
    ("get", "/openapi.json"),
    ("get", "/v1/models"),
    ("get", "/v1/config"),
    ("get", "/v1/screen"),
    ("get", "/v1/screen/info"),
    ("get", "/v1/monitors"),
    ("post", "/v1/actions"),
    ("post", "/v1/actions/batch"),
    ("get", "/v1/windows"),
    ("get", "/v1/clipboard"),
    ("put", "/v1/clipboard"),
    ("post", "/v1/overlay"),
    ("delete", "/v1/overlay"),
    ("delete", "/v1/overlay/{id}"),
    ("get", "/v1/sessions"),
    ("post", "/v1/sessions"),
    ("get", "/v1/sessions/{id}"),
    ("delete", "/v1/sessions/{id}"),
    ("post", "/v1/sessions/{id}/messages"),
    ("post", "/v1/sessions/{id}/stop"),
    ("post", "/v1/sessions/{id}/pause"),
    ("post", "/v1/sessions/{id}/resume"),
    ("post", "/v1/sessions/{id}/audio"),
    ("get", "/v1/sessions/{id}/events"),
    ("get", "/v1/sessions/{id}/ws"),
];

fn op(summary: &str, body: Option<&str>, ok: Value) -> Value {
    let mut o = json!({
        "summary": summary,
        "responses": {
            "200": ok,
            "default": {"description": "Error", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/ApiError"}}}},
        },
    });
    if let Some(schema) = body {
        o["requestBody"] = json!({
            "required": true,
            "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{schema}")}}},
        });
    }
    o
}

fn json_ok(schema: &str) -> Value {
    json!({"description": "OK", "content": {"application/json": {"schema": {"$ref": format!("#/components/schemas/{schema}")}}}})
}

fn plain_ok() -> Value {
    json!({"description": "OK"})
}

pub fn spec() -> Value {
    let id_param = json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "string", "format": "uuid"}}]);
    let mut paths = serde_json::Map::new();
    let id_param_ref = &id_param;
    fn put(paths: &mut serde_json::Map<String, Value>, path: &str, method: &str, o: Value) {
        paths.entry(path.to_string()).or_insert_with(|| json!({}))[method] = o;
    }
    let add = |paths: &mut serde_json::Map<String, Value>,
               path: &str,
               method: &str,
               mut o: Value,
               params: bool| {
        if params {
            o["parameters"] = id_param_ref.clone();
        }
        put(paths, path, method, o);
    };
    let open_op = |summary: &str| {
        let mut o = op(summary, None, plain_ok());
        o["security"] = json!([]);
        o
    };
    add(
        &mut paths,
        "/healthz",
        "get",
        open_op("Liveness probe"),
        false,
    );
    add(
        &mut paths,
        "/openapi.json",
        "get",
        open_op("This document"),
        false,
    );

    add(
        &mut paths,
        "/v1/models",
        "get",
        op("The configured model provider", None, json_ok("ModelInfo")),
        false,
    );
    add(
        &mut paths,
        "/v1/config",
        "get",
        op(
            "Effective configuration (secrets removed)",
            None,
            plain_ok(),
        ),
        false,
    );
    let mut screen = op(
        "Capture the screen (image bytes, or EncodedImage JSON with `Accept: application/json`)",
        None,
        plain_ok(),
    );
    screen["parameters"] = json!([
        {"name": "region", "in": "query", "schema": {"type": "string", "example": "x,y,width,height"}},
        {"name": "format", "in": "query", "schema": {"type": "string", "enum": ["png", "jpeg"]}},
        {"name": "max_side", "in": "query", "schema": {"type": "integer"}},
        {"name": "monitor", "in": "query", "schema": {"type": "string", "example": "2"}, "description": "Monitor number from 1, primary, pointer or all. A region is then relative to that monitor."},
        {"name": "quality", "in": "query", "schema": {"type": "integer", "minimum": 1, "maximum": 100}},
    ]);
    add(&mut paths, "/v1/screen", "get", screen, false);
    add(
        &mut paths,
        "/v1/screen/info",
        "get",
        op("Screen size", None, json_ok("ScreenInfo")),
        false,
    );
    add(
        &mut paths,
        "/v1/monitors",
        "get",
        op(
            "Connected monitors (1-based numbers elsewhere in the API)",
            None,
            plain_ok(),
        ),
        false,
    );
    add(
        &mut paths,
        "/v1/actions",
        "post",
        op(
            "Execute one action",
            Some("ActionRequest"),
            json_ok("ActionResult"),
        ),
        false,
    );
    add(
        &mut paths,
        "/v1/actions/batch",
        "post",
        op(
            "Execute several actions in order",
            Some("BatchActionRequest"),
            json_ok("BatchActionResponse"),
        ),
        false,
    );
    add(
        &mut paths,
        "/v1/windows",
        "get",
        op("List windows", None, plain_ok()),
        false,
    );
    add(
        &mut paths,
        "/v1/clipboard",
        "get",
        op("Read clipboard text", None, json_ok("ClipboardBody")),
        false,
    );
    add(
        &mut paths,
        "/v1/clipboard",
        "put",
        op("Set clipboard text", Some("ClipboardBody"), plain_ok()),
        false,
    );
    add(
        &mut paths,
        "/v1/overlay",
        "post",
        op(
            "Draw an overlay item",
            Some("OverlayRequest"),
            json_ok("OverlayResponse"),
        ),
        false,
    );
    add(
        &mut paths,
        "/v1/overlay",
        "delete",
        op("Clear the overlay", None, plain_ok()),
        false,
    );
    add(
        &mut paths,
        "/v1/overlay/{id}",
        "delete",
        op("Remove one overlay item", None, plain_ok()),
        false,
    );
    // The overlay item id is numeric, not a uuid.
    paths.get_mut("/v1/overlay/{id}").unwrap()["delete"]["parameters"] =
        json!([{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}]);
    add(
        &mut paths,
        "/v1/sessions",
        "get",
        op("List sessions", None, plain_ok()),
        false,
    );
    add(
        &mut paths,
        "/v1/sessions",
        "post",
        op(
            "Start an agent session",
            Some("CreateSessionRequest"),
            json_ok("SessionInfo"),
        ),
        false,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}",
        "get",
        op("Session status", None, json_ok("SessionInfo")),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}",
        "delete",
        op("Stop and forget a session", None, plain_ok()),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}/messages",
        "post",
        op(
            "Steer a running session",
            Some("MessageRequest"),
            plain_ok(),
        ),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}/stop",
        "post",
        op("Stop a session immediately", None, plain_ok()),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}/pause",
        "post",
        op("Pause a session", None, plain_ok()),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}/resume",
        "post",
        op("Resume a session", None, plain_ok()),
        true,
    );
    let mut audio = op(
        "Send one spoken utterance (audio/wav, or raw s16le PCM with ?rate=): transcribed, then applied as steering or a voice command",
        None,
        json_ok("AudioResponse"),
    );
    audio["requestBody"] =
        json!({"required": true, "content": {"audio/wav": {}, "application/octet-stream": {}}});
    add(&mut paths, "/v1/sessions/{id}/audio", "post", audio, true);
    add(
        &mut paths,
        "/v1/sessions/{id}/events",
        "get",
        op(
            "Server-sent events: backlog then live (ends when the session ends)",
            None,
            json!({"description": "text/event-stream of Event objects"}),
        ),
        true,
    );
    add(
        &mut paths,
        "/v1/sessions/{id}/ws",
        "get",
        op(
            "WebSocket: server sends Event JSON, client sends ClientMessage JSON",
            None,
            json!({"description": "101 Switching Protocols"}),
        ),
        true,
    );

    let object = |props: Value, required: &[&str]| json!({"type": "object", "properties": props, "required": required});
    let action = json!({
        "description": "Tagged by `type`: mouse_move, click, drag, scroll, type, key, wait, screenshot, cursor_position, list_windows, focus_window, workspace (to: next | previous | 1-based number), window (op: focus | minimize | maximize | restore | fullscreen | exit_fullscreen | show_desktop | close; focus takes title), clipboard_get, clipboard_set, open_url, annotate, clear_overlay, done",
        "type": "object",
        "required": ["type"],
        "properties": {"type": {"type": "string"}},
        "additionalProperties": true,
    });
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Veilrig API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Local computer-use agent API. Send `Authorization: Bearer <token>` (or `x-api-key`).",
            "license": {"name": "MIT"},
        },
        "security": [{"bearer": []}],
        "paths": Value::Object(paths),
        "components": {
            "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Action": action,
                "ApiError": object(json!({"error": object(json!({"code": {"type": "string"}, "message": {"type": "string"}}), &["code", "message"])}), &["error"]),
                "ModelInfo": object(json!({"provider": {"type": "string"}, "model": {"type": "string"}}), &["provider", "model"]),
                "ScreenInfo": object(json!({"width": {"type": "integer"}, "height": {"type": "integer"}}), &["width", "height"]),
                "ActionRequest": object(json!({"action": {"$ref": "#/components/schemas/Action"}, "confirm": {"type": "boolean"}}), &["action"]),
                "ActionResult": object(json!({"outcome": {"type": "object"}}), &["outcome"]),
                "BatchActionRequest": object(json!({"actions": {"type": "array", "items": {"$ref": "#/components/schemas/Action"}}, "confirm": {"type": "boolean"}, "stop_on_error": {"type": "boolean"}}), &["actions"]),
                "BatchActionResponse": object(json!({"results": {"type": "array", "items": {"type": "object"}}}), &["results"]),
                "ClipboardBody": object(json!({"text": {"type": "string"}}), &["text"]),
                "OverlayRequest": object(json!({"item": {"type": "object", "description": "Tagged by `kind`: box, highlight, arrow, text, status"}}), &["item"]),
                "OverlayResponse": object(json!({"id": {"type": "integer"}}), &["id"]),
                "CreateSessionRequest": object(json!({
                    "task": {"type": "string"},
                    "speed": {"type": "string", "enum": ["careful", "default", "fastest"]},
                    "mouse_speed": {"type": "number"},
                    "background_click": {"type": "boolean", "description": "Click through the window under the target without moving the real pointer, when possible"},
                    "max_steps": {"type": "integer"},
                    "mode": {"type": "string", "enum": ["drive", "dry_run", "guide", "background"]},
                    "emit_frames": {"type": "boolean"},
                }), &["task"]),
                "SessionInfo": object(json!({
                    "id": {"type": "string", "format": "uuid"},
                    "task": {"type": "string"},
                    "state": {"type": "string", "enum": ["pending", "running", "paused", "finished", "stopped", "failed"]},
                    "summary": {"type": "string"},
                    "error": {"type": "string"},
                    "events": {"type": "integer"},
                }), &["id", "task", "state", "events"]),
                "AudioResponse": object(json!({"text": {"type": "string"}, "action": {"type": "string", "enum": ["message", "stop", "pause", "resume", "ignored"]}}), &["text", "action"]),
                "MessageRequest": object(json!({"text": {"type": "string"}}), &["text"]),
            },
        },
    })
}
