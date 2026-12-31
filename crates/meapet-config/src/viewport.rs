//! Normalized coordinates shared by the legacy importer, panel and renderer.
//! The original 'window_mask' stores the center and radii of a rectangle.
//! Coordinates and polygon points always refer to the complete model canvas.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct WindowMask {
    pub enabled: bool,
    pub cx: f64,
    pub cy: f64,
    pub rw: f64,
    pub rh: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PlacementAnchor {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct WindowShape {
    pub enabled: bool,
    pub contours: Vec<Contour>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Contour {
    pub operation: ContourOperation,
    pub points: Vec<[f64; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContourOperation {
    Add,
    Subtract,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Live2dViewport {
    pub window_mask: WindowMask,
    pub placement_anchor: PlacementAnchor,
    pub window_shape: WindowShape,
}

impl Default for Live2dViewport {
    fn default() -> Self {
        Self::parse(&Value::Null, false)
    }
}

impl<'de> Deserialize<'de> for Live2dViewport {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&Value::deserialize(d)?, false))
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}

fn coordinate(n: f64) -> f64 {
    (n.clamp(0.0, 1.0) * 1e6).round() / 1e6
}

impl Live2dViewport {
    pub(crate) fn parse(value: &Value, legacy: bool) -> Self {
        let raw = &value["window_mask"];
        let field = |key: &str, fallback: f64, min: f64, max: f64| {
            number(&raw[key]).unwrap_or(fallback).clamp(min, max)
        };
        // v1 enabled cropping by default. Existing v2 users see the full canvas.
        let mask = WindowMask {
            enabled: raw["enabled"].as_bool().unwrap_or(legacy),
            cx: field("cx", 0.54, 0.05, 0.95),
            cy: field("cy", 0.40, 0.05, 0.95),
            rw: field("rw", 0.30, 0.10, 0.55),
            rh: field("rh", 0.40, 0.10, 0.55),
        };
        let anchor = &value["placement_anchor"];
        let (x, y) = if mask.enabled {
            (mask.cx, mask.cy + mask.rh)
        } else {
            (0.5, 1.0)
        };
        let shape = &value["window_shape"];
        let mut contours = Vec::new();
        for item in shape["contours"].as_array().into_iter().flatten() {
            let operation = match item["operation"]
                .as_str()
                .unwrap_or("add")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "add" => ContourOperation::Add,
                "subtract" => ContourOperation::Subtract,
                _ => continue,
            };
            let mut points = Vec::new();
            for p in item["points"].as_array().into_iter().flatten() {
                let (Some(px), Some(py)) = (number(&p[0]), number(&p[1])) else {
                    continue;
                };
                let point = [coordinate(px), coordinate(py)];
                if points.last() != Some(&point) {
                    points.push(point);
                }
                if points.len() == 128 {
                    break;
                }
            }
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            if points.len() >= 3
                && points[2..]
                    .iter()
                    .any(|p| *p != points[0] && *p != points[1])
            {
                contours.push(Contour { operation, points });
                if contours.len() == 32 {
                    break;
                }
            }
        }
        Self {
            window_mask: mask,
            placement_anchor: PlacementAnchor {
                x: coordinate(number(&anchor["x"]).unwrap_or(x)),
                y: coordinate(number(&anchor["y"]).unwrap_or(y)),
            },
            window_shape: WindowShape {
                enabled: shape["enabled"].as_bool().unwrap_or(false),
                contours,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{parse_or_migrate_value, Live2dConfig};
    use serde_json::json;

    #[test]
    fn legacy_crop_anchor_and_contours_roundtrip_without_enabling_crop_on_old_rust_installs() {
        let old = json!({"live2d":{"enabled":true,"scale":0.15,
        "window_mask":{"cx":0.61,"cy":0.39,"rh":0.38},
        "window_shape":{"enabled":true,"contours":[
          {"points":[[0,0],[1,0],[1,0],[1,1],[0,0]]},
          {"operation":"subtract","points":[[0.5,0.1],[0.7,0.1],[0.6,0.2]]},
          {"operation":"ignore","points":[[0,0],[0,1],[1,1]]}
        ]}}});
        let live = parse_or_migrate_value(old).unwrap().config.live2d;
        let v = &live.viewport;
        assert!(v.window_mask.enabled);
        assert_eq!((v.placement_anchor.x, v.placement_anchor.y), (0.61, 0.77));
        assert_eq!(v.window_shape.contours.len(), 2);
        assert_eq!(v.window_shape.contours[0].points.len(), 3);
        let serialized = serde_json::to_value(&live).unwrap();
        assert_eq!(serialized["window_mask"]["cx"], 0.61);
        assert!(serialized.get("viewport").is_none());
        assert_eq!(
            serde_json::from_value::<Live2dConfig>(serialized).unwrap(),
            live
        );
        let rust: Live2dConfig = serde_json::from_value(json!({"enabled":true})).unwrap();
        assert!(!rust.viewport.window_mask.enabled);
        assert_eq!(rust.viewport.placement_anchor.y, 1.0);
    }

    #[test]
    fn malformed_and_excessive_geometry_is_bounded() {
        let shape =
            json!({"points": (0..200).map(|i|json!([i as f64/200.0, i%2])).collect::<Vec<_>>()});
        let live: Live2dConfig = serde_json::from_value(json!({
            "window_mask":{"enabled":true,"cx":-4,"rh":6},
            "placement_anchor":{"x":0.12,"y":12},
            "window_shape":{"enabled":true,"contours":vec![shape;40]}
        }))
        .unwrap();
        let v = live.viewport;
        assert_eq!(v.window_mask.cx, 0.05);
        assert_eq!(v.window_mask.rh, 0.55);
        assert_eq!((v.placement_anchor.x, v.placement_anchor.y), (0.12, 1.0));
        assert_eq!(v.window_shape.contours.len(), 32);
        assert_eq!(v.window_shape.contours[0].points.len(), 128);
    }
}
