//! The part as Studio's CAD engine meshed it, drawn while its design is still being worked out.
//!
//! Display only, as `open_meshing`'s growing picture is: the session keeps the design it has, and
//! commands, exports and saved files never read these bodies. The host takes the picture away once
//! the design it stands for is in the window.

use std::sync::Arc;

use cad_values::Vec3;
use serde_json::{Value, json};
use solidcraft_engine::{
    doc::{ModelBody, ModelState, canvas::base64_decode, world_body_paths, world_state},
    geom::{Aabb3, Vec3Geom as _},
    kernel,
};

use crate::SolveApp;

const MAX_VALUES: usize = 30_000_000;

fn words(p: &Value, name: &str) -> Result<Vec<[u8; 4]>, String> {
    let bytes = p.get(name).and_then(Value::as_str).and_then(base64_decode).ok_or_else(|| format!("missing or invalid `{name}`"))?;
    let (words, rest) = bytes.as_chunks::<4>();
    if !rest.is_empty() || words.len() % 3 != 0 || words.len() > MAX_VALUES {
        return Err(format!("`{name}` has the wrong size"));
    }
    Ok(words.to_vec())
}

fn points(p: &Value, name: &str) -> Result<Vec<Vec3>, String> {
    let at = |w: [u8; 4]| f64::from(f32::from_le_bytes(w));
    Ok(words(p, name)?.as_chunks::<3>().0.iter().map(|&[x, y, z]| Vec3::new(at(x), at(y), at(z))).collect())
}

struct Part {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

impl Part {
    fn read(p: &Value) -> Result<Part, String> {
        let part = Part {
            positions: points(p, "positions")?,
            normals: points(p, "normals")?,
            triangles: words(p, "indices")?.as_chunks::<3>().0.iter().map(|t| t.map(u32::from_le_bytes)).collect(),
        };
        let corners = part.positions.len();
        if part.normals.len() != corners || part.triangles.iter().flatten().any(|&i| i as usize >= corners) {
            return Err("a part's triangles do not match its points".into());
        }
        Ok(part)
    }

    /// `m` is column-major, a rigid placement or a mirrored one.
    fn placed(&self, m: &[f64; 16]) -> kernel::Result<kernel::Body> {
        let turn =
            |v: Vec3| Vec3::new(m[0] * v.x + m[4] * v.y + m[8] * v.z, m[1] * v.x + m[5] * v.y + m[9] * v.z, m[2] * v.x + m[6] * v.y + m[10] * v.z);
        let to = Vec3::new(m[12], m[13], m[14]);
        let positions: Vec<Vec3> = self.positions.iter().map(|&p| turn(p) + to).collect();
        let turned: Vec<Vec3> = self.normals.iter().map(|&n| turn(n)).collect();
        let mut triangles = Vec::with_capacity(self.triangles.len());
        let mut normals = Vec::with_capacity(self.triangles.len());
        for &[a, b, c] in &self.triangles {
            let at = |i: u32| positions.get(i as usize).copied().unwrap_or(Vec3::ZERO);
            let flat = (at(b) - at(a)).cross(at(c) - at(a));
            // A sliver has no side to light.
            if flat.normalized().is_none() {
                continue;
            }
            triangles.push([a, b, c]);
            normals.push([a, b, c].map(|i| turned.get(i as usize).copied().filter(|n| n.is_finite() && n.normalized().is_some()).unwrap_or(flat)));
        }
        kernel::mesh_body_with_normals(&positions, &triangles, &normals)
    }
}

fn numbers<const N: usize>(p: &Value, name: &str) -> Option<[f64; N]> {
    let read: Vec<f64> = p.get(name)?.as_array()?.iter().filter_map(Value::as_f64).collect();
    read.try_into().ok()
}

fn read(p: &Value) -> Result<ModelState, String> {
    let list = |name: &str| p.get(name).and_then(Value::as_array).ok_or_else(|| format!("missing `{name}`"));
    let parts = list("parts")?.iter().map(Part::read).collect::<Result<Vec<_>, _>>()?;
    let mut bodies = Vec::new();
    for (i, b) in list("bodies")?.iter().enumerate() {
        let part = b.get("part").and_then(Value::as_u64).and_then(|i| parts.get(usize::try_from(i).ok()?)).ok_or("a body names no part")?;
        let matrix = numbers::<16>(b, "matrix").ok_or("a body needs its 16 matrix values")?;
        #[expect(clippy::cast_possible_truncation, reason = "a display colour")]
        let colour = numbers::<3>(b, "color").map(|c| c.map(|v| v as f32));
        let body = part.placed(&matrix).map_err(|e| e.to_string())?.with_color(colour);
        bodies.push(ModelBody::new(format!("Studio preview {}", i + 1), body, 0));
    }
    if bodies.is_empty() {
        return Err("nothing to show".into());
    }
    Ok(ModelState::default().with_bodies(bodies))
}

/// `{parts, bodies}` shows them in place of the design's own bodies; `{}` takes them away.
pub(crate) fn control(app: &mut SolveApp, p: &Value) -> Result<Value, String> {
    app.studio_preview = if p.get("bodies").is_some() { Some(Arc::new(read(p)?)) } else { None };
    Ok(json!({"shown": app.studio_preview.as_ref().map_or(0, |st| st.bodies.len())}))
}

/// Each placed body's occurrences, outermost first, and its box, for the host to lay an exploded
/// view out by.
pub(crate) fn placed(app: &SolveApp) -> Value {
    let (doc, st) = (&app.session.doc, app.session.model.state());
    let Ok(world) = world_state(doc, &st) else { return Value::Array(Vec::new()) };
    let paths = world_body_paths(doc, &st);
    let parts = world.bodies.iter().zip(paths).filter(|(_, path)| !path.is_empty()).map(|(b, path)| {
        let Aabb3 { min, max } = b.mesh_bounds();
        json!({"path": path, "min": [min.x, min.y, min.z], "max": [max.x, max.y, max.z]})
    });
    Value::Array(parts.collect())
}

/// What Fit frames while the picture is up.
pub(crate) fn bounds(app: &SolveApp) -> Option<Aabb3> {
    let st = app.studio_preview.as_ref()?;
    Some(st.bodies.iter().fold(Aabb3::EMPTY, |all, b| all.union(&b.mesh_bounds())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use solidcraft_engine::{Session, doc::canvas::base64_encode};

    #[test]
    fn a_preview_is_drawn_and_framed_and_never_joins_the_design() {
        let mut app = SolveApp::new(Session::default(), Default::default());
        let pack = |v: &[f32]| base64_encode(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>());
        let part = json!({
            "positions": pack(&[0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 0.0, 10.0, 0.0]),
            "normals": pack(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            "indices": base64_encode(&[0u32, 1, 2].iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()),
        });
        let at = |x: f64| json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, 0, 5, 1]);
        let two = json!({"parts": [part], "bodies": [{"part": 0, "matrix": at(0.0), "color": [1, 0, 0]}, {"part": 0, "matrix": at(20.0)}]});
        assert_eq!(control(&mut app, &two).unwrap()["shown"], 2);
        assert_eq!(crate::open_meshing::shown_world(&app).bodies.len(), 2);
        let b = crate::viewport::view_bounds(&app);
        assert_eq!((b.min, b.max), (Vec3::new(0.0, 0.0, 5.0), Vec3::new(30.0, 10.0, 5.0)));
        assert!(app.session.doc.features.is_empty() && !app.session.is_dirty());
        // A bad picture leaves the one that is up.
        assert!(control(&mut app, &json!({"parts": [part], "bodies": [{"part": 1, "matrix": at(0.0)}]})).is_err());
        assert_eq!(crate::open_meshing::shown_world(&app).bodies.len(), 2);
        control(&mut app, &json!({})).unwrap();
        assert!(crate::open_meshing::shown_world(&app).bodies.is_empty());
    }
}
