//! Compare-and-set source parameter aliases without yielding to another UI edit.
use crate::{
    SolveApp,
    control::{self, Outcome},
    control_params::Batch,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    name: String,
    expression: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    document_id: String,
    revision: u64,
    parameters: Vec<Parameter>,
}

pub(crate) fn reconcile(app: &mut SolveApp, params: &Value) -> Result<Value, String> {
    let q: Request = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
    if q.document_id != app.session.document_id || q.revision != app.session.design_revision() {
        return Ok(json!({"applied": false}));
    }
    let commands =
        q.parameters.into_iter().map(|p| json!({"command":"parameters.change", "params":{"name":p.name,"expression":p.expression}})).collect();
    let outcome = control::batch(app, Batch { commands, rollback: true, coalesce_parameters: true, timings: false, profile: false });
    match outcome {
        Outcome::Done(value) if value["ok"] == true && value["result"].get("failed").is_none() => {
            let mut result = crate::documents::export(app)?;
            result["applied"] = json!(true);
            Ok(result)
        }
        Outcome::Done(value) => Err(format!("parameter reconciliation refused: {value}")),
        _ => Err("parameter reconciliation must complete synchronously".into()),
    }
}
