//! Disposable evaluated snapshots for embedded hosts. The ordinary design remains authoritative;
//! the existing .sc cache reader binds geometry to its document, platform and kernel route.
use serde_json::{Value, json};
use solidcraft_engine::{
    Session,
    doc::canvas::{base64_decode, base64_encode},
    io,
};

use crate::SolveApp;

const FORMAT: &str = "solidcraft-evaluated/1";
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn source_key(p: &Value) -> Result<&str, String> {
    p.get("source_key")
        .and_then(Value::as_str)
        .filter(|key| key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
        .ok_or_else(|| "source_key must be a lowercase SHA-256 digest".into())
}

fn decode(p: &Value) -> Result<Vec<u8>, String> {
    let key = source_key(p)?;
    let snapshot = p.get("snapshot").ok_or("missing snapshot")?;
    if snapshot.get("format").and_then(Value::as_str) != Some(FORMAT) || snapshot.get("source_key").and_then(Value::as_str) != Some(key) {
        return Err("snapshot identity does not match the current source".into());
    }
    let data = snapshot.get("data").and_then(Value::as_str).ok_or("missing snapshot data")?;
    if data.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err("snapshot exceeds size limit".into());
    }
    let bytes = base64_decode(data).ok_or("invalid snapshot encoding")?;
    if bytes.len() > MAX_BYTES || base64_encode(&bytes) != data {
        return Err("invalid snapshot encoding or size".into());
    }
    Ok(bytes)
}

pub(crate) fn export(app: &mut SolveApp, p: &Value) -> Result<Value, String> {
    let key = source_key(p)?;
    if p.get("document_id").and_then(Value::as_str) != Some(app.session.document_id.as_str()) {
        return Err("the active native document changed".into());
    }
    let revision = p.get("revision").and_then(Value::as_u64).ok_or("missing revision")?;
    if revision != app.session.design_revision() || app.session.is_dirty() {
        return Err("snapshot requires the acknowledged native revision".into());
    }
    write(&app.session, key)
}

fn write(session: &Session, key: &str) -> Result<Value, String> {
    if session.model.checking_features() || session.model.results.iter().any(|r| r.error.is_some()) {
        return Err("snapshot requires a completed, successful evaluation".into());
    }
    let saved = session.model.saved_if_checked(&session.doc).ok_or("native model cache is not ready")?;
    let bytes = io::write_design_container_with_cache(&session.doc, io::DesignCompression::Fast, None, Some(&saved)).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("snapshot exceeds size limit".into());
    }
    Ok(json!({"format": FORMAT, "source_key": key, "bytes": bytes.len(), "data": base64_encode(&bytes)}))
}

/// Evaluates a design with no app around it, for a host that runs this in a worker while the
/// window keeps showing the last model. The reply is what `document.snapshot.import` takes.
pub fn evaluate(p: &Value) -> Result<Value, String> {
    let key = source_key(p)?;
    let text = p.get("text").and_then(Value::as_str).ok_or("missing `text` (the design's JSON)")?;
    let mut doc = io::read_design(text.as_bytes()).map_err(|e| e.to_string())?;
    if let Some(name) = p.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()) {
        doc.name = name.to_string();
    }
    doc.print_faces.clear();
    write(&Session::opened(doc, None), key)
}

pub(crate) fn import(app: &mut SolveApp, p: &Value) -> Result<Value, String> {
    if app.file_picker_busy() || app.file_load.busy() || app.docs.save_prompt_busy() {
        return Err("a file is being opened or saved: try again".into());
    }
    if !crate::documents::active_is_blank(app) {
        return Err("snapshot import requires an empty native document".into());
    }
    let bytes = decode(p)?;
    let (doc, saved) = io::read_design_with_model(&bytes).map_err(|e| e.to_string())?;
    let saved = saved.ok_or("snapshot geometry is absent or incompatible with this kernel/runtime")?;
    crate::documents::replace_imported_session(app, Session::opened(doc, Some(&saved)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_identity_and_encoding_are_strict() {
        let key = "a".repeat(64);
        let mut p = json!({"source_key": key, "snapshot": {"format": FORMAT, "source_key": key, "data": "YWJj"}});
        assert_eq!(decode(&p).unwrap(), b"abc");
        p["snapshot"]["source_key"] = json!("b".repeat(64));
        assert!(decode(&p).is_err());
        p["snapshot"]["source_key"] = p["source_key"].clone();
        p["snapshot"]["data"] = json!("YWJj\n");
        assert!(decode(&p).is_err());
        p["source_key"] = json!("A".repeat(64));
        assert!(decode(&p).is_err());
    }

    #[cfg(feature = "solidcore")]
    #[test]
    fn acknowledged_geometry_round_trips_and_dirty_geometry_is_refused() {
        let mut app = SolveApp::new(Session::default(), Default::default());
        app.session.execute("solid.box", &json!({"length": 10, "width": 12, "height": 14})).unwrap();
        let key = "a".repeat(64);
        let args = json!({"source_key": key, "document_id": app.session.document_id, "revision": app.session.design_revision()});
        assert!(export(&mut app, &args).is_err());
        app.session.mark_saved();
        let snapshot = export(&mut app, &args).unwrap();
        let mut restored = SolveApp::new(Session::default(), Default::default());
        let reply = import(&mut restored, &json!({"source_key": key, "snapshot": snapshot})).unwrap();
        assert_eq!(reply["errors"], 0);
        assert_eq!(restored.session.doc.features.len(), app.session.doc.features.len());
        assert_eq!(restored.session.model.results.len(), app.session.model.results.len());
        assert!(!restored.session.is_dirty());
        // The same design evaluated with no app opens as the same model.
        let text = crate::documents::export(&mut app).unwrap()["text"].clone();
        let worked = evaluate(&json!({"source_key": key, "name": "Plate", "text": text})).unwrap();
        let mut swapped = SolveApp::new(Session::default(), Default::default());
        assert_eq!(import(&mut swapped, &json!({"source_key": key, "snapshot": worked})).unwrap()["errors"], 0);
        assert_eq!(swapped.session.doc.name, "Plate");
        assert_eq!(swapped.session.model.results.len(), app.session.model.results.len());
    }

    #[test]
    fn snapshot_without_native_geometry_changes_nothing() {
        let mut app = SolveApp::new(Session::default(), Default::default());
        let id = app.session.document_id.clone();
        let bytes = io::write_design_container_with_cache(&app.session.doc, io::DesignCompression::Fast, None, None).unwrap();
        let key = "a".repeat(64);
        let p = json!({"source_key": key, "snapshot": {"format": FORMAT, "source_key": key, "data": base64_encode(&bytes)}});
        assert!(import(&mut app, &p).is_err());
        assert_eq!(app.session.document_id, id);
    }
}
