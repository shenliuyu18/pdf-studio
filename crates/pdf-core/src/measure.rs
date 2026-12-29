//! Engineering measurement geometry: length, perimeter, polygon area, angle and scale calibration.
//! Pure geometry (cross-platform unit-testable on Ubuntu CI).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasureInput {
    pub kind: String, // "length" | "perimeter" | "area" | "angle"
    pub points: Vec<[f64; 2]>,
    #[serde(default)]
    pub scale_mm_per_pt: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>, // "mm" | "cm" | "m" | "in"
    #[serde(default)]
    pub precision: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasureResult {
    pub value: f64,
    pub unit_label: String,
    pub display: String,
    pub raw_pt: f64,
    pub angle_deg: Option<f64>,
    pub scale_mm_per_pt: f64,
}

fn unit_factor_from_mm(unit: &str) -> f64 {
    match unit {
        "cm" => 0.1,
        "m" => 0.001,
        "in" => 1.0 / 25.4,
        _ => 1.0,
    }
}

pub fn compute_measure(input: &MeasureInput) -> Result<MeasureResult, String> {
    let scale_mm_per_pt = input.scale_mm_per_pt.unwrap_or(25.4 / 72.0);
    if !scale_mm_per_pt.is_finite() || scale_mm_per_pt <= 0.0 {
        return Err("比例系数必须为大于 0 的有限数值".into());
    }
    let unit = input.unit.as_deref().unwrap_or("mm");
    let uf = unit_factor_from_mm(unit);
    let precision = input.precision.unwrap_or(2).min(4);
    let pts = &input.points;

    let seg_len = |a: &[f64; 2], b: &[f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();

    match input.kind.as_str() {
        "length" => {
            if pts.len() < 2 { return Err("长度测量至少需要 2 个测量点".into()); }
            let dist_pt: f64 = pts.windows(2).map(|w| seg_len(&w[0], &w[1])).sum();
            let val = dist_pt * scale_mm_per_pt * uf;
            let unit_label = unit.to_string();
            let v = format!("{:.*}", precision as usize, val);
            Ok(MeasureResult {
                value: val, unit_label: unit_label.clone(), display: format!("{v} {unit_label}"),
                raw_pt: dist_pt, angle_deg: None, scale_mm_per_pt,
            })
        }
        "perimeter" | "area" => {
            if pts.len() < 3 { return Err("周长/面积测量至少需要 3 个顶点（双击或右键结束闭合）".into()); }
            let mut perim_pt: f64 = pts.windows(2).map(|w| seg_len(&w[0], &w[1])).sum();
            perim_pt += seg_len(&pts[pts.len() - 1], &pts[0]);
            let mut sum = 0.0f64;
            for i in 0..pts.len() {
                let a = &pts[i];
                let b = &pts[(i + 1) % pts.len()];
                sum += a[0] * b[1] - b[0] * a[1];
            }
            let area_pt2 = (sum / 2.0).abs();
            if input.kind == "perimeter" {
                let val = perim_pt * scale_mm_per_pt * uf;
                let v = format!("{:.*}", precision as usize, val);
                Ok(MeasureResult {
                    value: val, unit_label: unit.to_string(), display: format!("{v} {unit}"),
                    raw_pt: perim_pt, angle_deg: None, scale_mm_per_pt,
                })
            } else {
                let unit2 = match unit { "mm" => "mm²", "cm" => "cm²", "m" => "m²", _ => "in²" };
                let val = area_pt2 * scale_mm_per_pt.powi(2) * uf.powi(2);
                let v = format!("{:.*}", precision as usize, val);
                Ok(MeasureResult {
                    value: val, unit_label: unit2.to_string(), display: format!("面积 {v} {unit2}"),
                    raw_pt: area_pt2, angle_deg: None, scale_mm_per_pt,
                })
            }
        }
        "angle" => {
            if pts.len() < 3 { return Err("角度测量需要依次点击：起点、顶点、终点共 3 点".into()); }
            let (vx, vy) = (pts[1][0], pts[1][1]);
            let (ax, ay) = (pts[0][0] - vx, pts[0][1] - vy);
            let (bx, by) = (pts[2][0] - vx, pts[2][1] - vy);
            let la = (ax * ax + ay * ay).sqrt();
            let lb = (bx * bx + by * by).sqrt();
            if la < 1e-9 || lb < 1e-9 { return Err("角度测量的边长不能为 0".into()); }
            let cos_t = ((ax * bx + ay * by) / (la * lb)).clamp(-1.0, 1.0);
            let deg = cos_t.acos().to_degrees();
            let v = format!("{:.*}", precision as usize, deg);
            Ok(MeasureResult {
                value: deg, unit_label: "°".into(), display: format!("角度 {v}°"),
                raw_pt: deg, angle_deg: Some(deg), scale_mm_per_pt,
            })
        }
        other => Err(format!("不支持的测量类型: {other}")),
    }
}

pub fn calibrate_scale_mm_per_pt(dist_pt: f64, real_value: f64, real_unit: &str) -> Result<f64, String> {
    if dist_pt <= 1e-6 || real_value <= 0.0 { return Err("校准长度与实际数值必须大于 0".into()); }
    let mm = match real_unit { "cm" => real_value * 10.0, "m" => real_value * 1000.0, "in" => real_value * 25.4, _ => real_value };
    Ok(mm / dist_pt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_pt_to_mm_length_matches_one_inch() {
        let r = compute_measure(&MeasureInput {
            kind: "length".into(), points: vec![[0.0, 0.0], [72.0, 0.0]],
            scale_mm_per_pt: None, unit: Some("mm".into()), precision: Some(4),
        }).unwrap();
        assert!((r.value - 25.4).abs() < 1e-6, "72pt = 25.4mm, got {}", r.value);
        assert_eq!(r.unit_label, "mm");
    }

    #[test]
    fn area_shoelace_and_unit_conversion() {
        let r = compute_measure(&MeasureInput {
            kind: "area".into(), points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            scale_mm_per_pt: Some(1.0), unit: Some("cm".into()), precision: Some(2),
        }).unwrap();
        assert!((r.value - 1.0).abs() < 1e-9, "100 mm² = 1 cm², got {}", r.value);
        assert_eq!(r.unit_label, "cm²");
    }

    #[test]
    fn angle_right_angle_and_calibration() {
        let r = compute_measure(&MeasureInput {
            kind: "angle".into(), points: vec![[0.0, 0.0], [0.0, 10.0], [10.0, 10.0]],
            scale_mm_per_pt: None, unit: None, precision: None,
        }).unwrap();
        assert!((r.value - 90.0).abs() < 1e-6);
        let scale = calibrate_scale_mm_per_pt(100.0, 20.0, "mm").unwrap();
        assert!((scale - 0.2).abs() < 1e-9);
    }
}
