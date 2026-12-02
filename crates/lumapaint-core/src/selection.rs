//! Ordered region operations keep selection editing independent of raster resolution.
use crate::document::{Point, MAX_DOCUMENT_DIMENSION};
use serde::{Deserialize, Deserializer, Serialize};

pub const MAX_SELECTION_REGIONS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionShape {
    Rectangle,
    Ellipse,
    Polygon,
    Stroke,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionOperation {
    Replace,
    Add,
    Subtract,
    Intersect,
    Invert,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionRegion {
    /// Quick-mask brush target gray and hardness; ordinary boolean regions omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<[f32; 2]>,
    pub shape: SelectionShape,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<Point>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub radius: f32,
    /// Document pixels: left, top, width, height. Movement may place regions off-page.
    pub bounds: [f32; 4],
    pub operation: SelectionOperation,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.
}
impl SelectionRegion {
    fn contains(&self, point: Point) -> bool {
        let [x, y, w, h] = self.bounds;
        match self.shape {
            SelectionShape::Polygon => {
                let mut inside = false;
                let mut boundary = false;
                for (a, b) in self
                    .points
                    .iter()
                    .zip(self.points.iter().cycle().skip(1))
                    .take(self.points.len())
                {
                    // Even/odd paths may connect disjoint contours with a doubled
                    // bridge. Reversed edges cancel, including on the boundary.
                    // Count a vertex only at the start of its nonzero edge.
                    if segment_distance(point, *a, *b) < 0.0001
                        && (point.x - b.x).hypot(point.y - b.y) >= 0.0001
                    {
                        boundary = !boundary;
                    }
                    if (a.y > point.y) != (b.y > point.y)
                        && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
                    {
                        inside = !inside;
                    }
                }
                inside || boundary
            }
            SelectionShape::Stroke => {
                self.points
                    .windows(2)
                    .any(|pair| segment_distance(point, pair[0], pair[1]) <= self.radius)
                    || self
                        .points
                        .first()
                        .is_some_and(|p| (point.x - p.x).hypot(point.y - p.y) <= self.radius)
            }
            SelectionShape::Rectangle => {
                point.x >= x && point.y >= y && point.x < x + w && point.y < y + h
            }
            SelectionShape::Ellipse => {
                ((point.x - x - w * 0.5) / (w * 0.5)).powi(2)
                    + ((point.y - y - h * 0.5) / (h * 0.5)).powi(2)
                    <= 1.0
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Selection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster: Option<std::sync::Arc<crate::selection_raster::SelectionRaster>>,
    pub regions: Vec<SelectionRegion>,
}

// Read the single-shape selection clips already saved by earlier v1 builds.
impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Composite {
            #[serde(default)]
            raster: Option<std::sync::Arc<crate::selection_raster::SelectionRaster>>,
            regions: Vec<SelectionRegion>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Legacy {
            shape: SelectionShape,
            bounds: [f32; 4],
            inverted: bool,
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Composite(Composite),
            Legacy(Legacy),
        }
        let selection = match Saved::deserialize(deserializer)? {
            Saved::Composite(value) => Self {
                raster: value.raster,
                regions: value.regions,
            },
            Saved::Legacy(value) => {
                let mut selection = Self::new(value.shape, value.bounds);
                if value.inverted {
                    selection
                        .invert(MAX_DOCUMENT_DIMENSION, MAX_DOCUMENT_DIMENSION)
                        .map_err(serde::de::Error::custom)?;
                }
                selection
            }
        };
        selection.validate().map_err(serde::de::Error::custom)?;
        Ok(selection)
    }
}

impl Selection {
    pub fn new(shape: SelectionShape, bounds: [f32; 4]) -> Self {
        Self {
            raster: None,
            regions: vec![SelectionRegion {
                paint: None,
                points: Vec::new(),
                radius: 0.,
                shape,
                bounds,
                operation: SelectionOperation::Replace,
            }],
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if let Some(raster) = &self.raster {
            raster.validate()?;
        }
        if (self.regions.is_empty() && self.raster.is_none())
            || self.regions.len() > MAX_SELECTION_REGIONS
        {
            return Err("Invalid selection region count".into());
        }
        if self.regions.iter().map(|r| r.points.len()).sum::<usize>() > 32768 {
            return Err("Selection path exceeds point limit".into());
        }
        for (index, region) in self.regions.iter().enumerate() {
            if region.paint.is_some_and(|v| {
                v.iter().any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
                    || region.shape != SelectionShape::Stroke
                    || region.operation != SelectionOperation::Add
            }) {
                return Err("Invalid grayscale selection brush".into());
            }
            if region.points.iter().any(|p| {
                !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 16384. || p.y.abs() > 16384.
            }) || !region.radius.is_finite()
                || region.radius < 0.
                || region.radius > 512.
                || match region.shape {
                    SelectionShape::Polygon => region.points.len() < 3,
                    SelectionShape::Stroke => region.points.is_empty() || region.radius <= 0.,
                    _ => !region.points.is_empty() || region.radius != 0.,
                }
            {
                return Err("Invalid selection path".into());
            }
            let [x, y, w, h] = region.bounds;
            let limit = MAX_DOCUMENT_DIMENSION as f32;
            if !region.bounds.iter().all(|v| v.is_finite())
                || x.abs() > limit * 2.0
                || y.abs() > limit * 2.0
                || w < 1.0
                || h < 1.0
                || w > limit
                || h > limit
                || (self.raster.is_none()
                    && (index == 0) != (region.operation == SelectionOperation::Replace))
                || (region.operation == SelectionOperation::Invert
                    && region.shape != SelectionShape::Rectangle)
            {
                return Err("Invalid selection region".into());
            }
        }
        Ok(())
    }
    /// Half-open integer bounds for document pixel centers in one hard rectangle.
    pub(crate) fn pixel_rectangle(&self) -> Option<[u32; 4]> {
        let [region] = self.regions.as_slice() else {
            return None;
        };
        if self.raster.is_some()
            || region.shape != SelectionShape::Rectangle
            || region.operation != SelectionOperation::Replace
        {
            return None;
        }
        let [x, y, width, height] = region.bounds;
        Some([x, y, x + width, y + height].map(|edge| (edge - 0.5).ceil() as u32))
    }

    pub fn contains(&self, point: Point) -> bool {
        self.coverage(point) >= 0.5
    }
    pub fn coverage(&self, point: Point) -> f32 {
        let mut coverage = self.raster.as_ref().map_or(0., |mask| mask.coverage(point));
        for region in &self.regions {
            if let Some([value, hardness]) = region.paint {
                let distance = region
                    .points
                    .windows(2)
                    .map(|p| segment_distance(point, p[0], p[1]))
                    .fold(f32::INFINITY, f32::min)
                    .min(
                        region
                            .points
                            .first()
                            .map_or(f32::INFINITY, |p| (point.x - p.x).hypot(point.y - p.y)),
                    );
                let inner = region.radius * hardness;
                let edge = (region.radius + 1.).max(inner + 1.);
                let t = ((distance - inner) / (edge - inner)).clamp(0., 1.);
                let alpha = 1. - t * t * (3. - 2. * t);
                coverage = coverage * (1. - alpha) + value * alpha;
                continue;
            }
            let hit = if region.contains(point) { 1. } else { 0. };
            coverage = match region.operation {
                SelectionOperation::Replace => hit,
                SelectionOperation::Add => coverage.max(hit),
                SelectionOperation::Subtract => coverage * (1. - hit),
                SelectionOperation::Intersect => coverage.min(hit),
                SelectionOperation::Invert => hit * (1. - coverage),
            };
        }
        coverage
    }
    pub fn from_raster(mask: crate::selection_raster::SelectionRaster) -> Result<Self, String> {
        mask.validate()?;
        Ok(Self {
            raster: Some(std::sync::Arc::new(mask)),
            regions: vec![],
        })
    }
    pub fn rasterized(&self, dimensions: (u32, u32), limit: u32) -> Result<Self, String> {
        let scale = (limit as f32 / dimensions.0.max(dimensions.1) as f32).min(1.);
        let size = [
            (dimensions.0 as f32 * scale).ceil() as u32,
            (dimensions.1 as f32 * scale).ceil() as u32,
        ];
        if size.contains(&0) {
            return Err("Invalid selection dimensions".into());
        }
        let sx = dimensions.0 as f32 / size[0] as f32;
        let sy = dimensions.1 as f32 / size[1] as f32;
        let pixels = (0..size[0] * size[1])
            .map(|i| {
                (self.coverage(Point {
                    x: ((i % size[0]) as f32 + 0.5) * sx,
                    y: ((i / size[0]) as f32 + 0.5) * sy,
                }) * 255.)
                    .round() as u8
            })
            .collect::<Vec<_>>();
        Self::from_raster(crate::selection_raster::SelectionRaster::from_pixels(
            size,
            [sx, 0., 0., sy, 0., 0.],
            &pixels,
        )?)
    }
    pub fn has_soft_mask(&self) -> bool {
        self.raster.is_some() || self.regions.iter().any(|r| r.paint.is_some())
    }
    pub fn snapshot_summary(&self) -> Self {
        let ordered_bounds = self.regions.iter().any(|region| {
            region.paint.is_some()
                || matches!(
                    region.operation,
                    SelectionOperation::Subtract
                        | SelectionOperation::Intersect
                        | SelectionOperation::Invert
                )
        });
        if self.raster.is_none() && !ordered_bounds {
            return self.clone();
        }
        // Mixed raster/geometry selections must include appended boolean regions
        // in UI bounds (not just the source raster's extent).
        if !self.regions.is_empty() {
            let [left, top, right, bottom] = self.coverage_bounds().unwrap_or([0., 0., 1., 1.]);
            return Self::new(
                SelectionShape::Rectangle,
                [left, top, (right - left).max(1.), (bottom - top).max(1.)],
            );
        }
        let mask = self.raster.as_ref().unwrap();
        let [a, b, c, d, e, f] = mask.transform;
        let mut bounds = [mask.size[0], mask.size[1], 0, 0];
        for &[start, len, value] in mask.runs.iter() {
            if value < 128 {
                continue;
            }
            let top = start / mask.size[0];
            let bottom = (start + len - 1) / mask.size[0];
            let left = if top == bottom {
                start % mask.size[0]
            } else {
                0
            };
            let right = if top == bottom {
                left + len
            } else {
                mask.size[0]
            };
            bounds = [
                bounds[0].min(left),
                bounds[1].min(top),
                bounds[2].max(right),
                bounds[3].max(bottom + 1),
            ];
        }
        if bounds[2] == 0 {
            bounds = [0, 0, 1, 1];
        }
        let [l, t, r, bt] = bounds.map(|v| v as f32);
        let points =
            [(l, t), (r, t), (r, bt), (l, bt)].map(|(x, y)| [a * x + c * y + e, b * x + d * y + f]);
        let minx = points.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
        let miny = points.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        let maxx = points
            .iter()
            .map(|p| p[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let maxy = points
            .iter()
            .map(|p| p[1])
            .fold(f32::NEG_INFINITY, f32::max);
        Self::new(
            SelectionShape::Rectangle,
            [minx, miny, (maxx - minx).max(1.), (maxy - miny).max(1.)],
        )
    }
    pub fn ensure_capacity(&self) -> Result<(), String> {
        if self.regions.len() >= MAX_SELECTION_REGIONS {
            Err(
                "Selection operation limit reached (256). Deselect to start a new selection."
                    .into(),
            )
        } else {
            Ok(())
        }
    }
    pub fn invert(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.ensure_capacity()?;
        self.regions.push(SelectionRegion {
            paint: None,
            points: Vec::new(),
            radius: 0.,
            shape: SelectionShape::Rectangle,
            bounds: [0.0, 0.0, width as f32, height as f32],
            operation: SelectionOperation::Invert,
        });
        Ok(())
    }
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let limit = MAX_DOCUMENT_DIMENSION as f32 * 2.0;
        let mut dx = dx;
        let mut dy = dy;
        if let Some(mask) = &self.raster {
            dx = dx.clamp(-32768. - mask.transform[4], 32768. - mask.transform[4]);
            dy = dy.clamp(-32768. - mask.transform[5], 32768. - mask.transform[5]);
        }
        for region in &self.regions {
            dx = dx.clamp(-limit - region.bounds[0], limit - region.bounds[0]);
            dy = dy.clamp(-limit - region.bounds[1], limit - region.bounds[1]);
        }
        let mut moved = self.clone();
        if let Some(mask) = &self.raster {
            moved.raster = Some(
                mask.transformed([1., 0., 0., 1., dx, dy])
                    .map_or_else(|_| mask.clone(), std::sync::Arc::new),
            );
        }
        for region in &mut moved.regions {
            for p in &mut region.points {
                p.x += dx;
                p.y += dy;
            }
            region.bounds[0] += dx;
            region.bounds[1] += dy;
        }
        moved
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionMode {
    Replace,
    Add,
    Subtract,
    Intersect,
}

#[derive(Clone)]
pub(crate) struct SelectionGesture {
    pub vector_layer: Option<String>,
    pub start: Point,
    pub shape: SelectionShape,
    pub mode: SelectionMode,
    pub moving: bool,
    pub base: Option<Selection>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Brush, Document};

    fn point(x: f32, y: f32) -> Point {
        Point { x, y }
    }
    fn drag(
        doc: &mut Document,
        shape: SelectionShape,
        mode: SelectionMode,
        from: (f32, f32),
        to: (f32, f32),
    ) {
        doc.begin_selection_edit(point(from.0, from.1), shape, mode)
            .unwrap();
        doc.extend_selection(point(to.0, to.1), true);
    }
    fn hit(doc: &Document, x: f32, y: f32) -> bool {
        doc.selection().unwrap().contains(point(x, y))
    }

    #[test]
    fn intersect_selection_preserves_overlap_history_and_saved_mask() {
        let mut doc = Document::default();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (100., 100.),
            (300., 300.),
        );
        let before = doc.selection().cloned();
        drag(
            &mut doc,
            SelectionShape::Ellipse,
            SelectionMode::Intersect,
            (200., 100.),
            (400., 300.),
        );
        assert!(hit(&doc, 250., 200.));
        assert!(!hit(&doc, 150., 200.) && !hit(&doc, 350., 200.) && !hit(&doc, 205., 105.));
        let after = doc.selection().cloned();
        doc.set_tool_pixel_selection(before.clone()).unwrap();
        assert!(doc.commit_path_selection(after.clone()).unwrap());
        doc.undo();
        assert_eq!(doc.selection(), before.as_ref());
        doc.redo();
        assert_eq!(doc.selection(), after.as_ref());
        let loaded = Document::decode(&doc.encode().unwrap()).unwrap();
        assert_eq!(loaded.selection(), after.as_ref());
        doc.set_path_selection(
            vec![
                point(500., 500.),
                point(600., 500.),
                point(600., 600.),
                point(500., 600.),
            ],
            0.,
            SelectionMode::Intersect,
        )
        .unwrap();
        assert!(!hit(&doc, 250., 200.) && !hit(&doc, 550., 550.));
        assert!(
            doc.selection().is_some(),
            "empty intersection must not turn into unrestricted painting"
        );
        let mut fresh = Document::default();
        fresh
            .set_path_selection(vec![point(30., 30.)], 10., SelectionMode::Intersect)
            .unwrap();
        assert!(hit(&fresh, 30., 30.) && !hit(&fresh, 60., 60.));
    }

    #[test]
    fn additive_and_subtractive_drags_take_priority_over_moving() {
        let mut doc = Document::default();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (100.0, 100.0),
            (300.0, 300.0),
        );
        drag(
            &mut doc,
            SelectionShape::Ellipse,
            SelectionMode::Add,
            (220.0, 100.0),
            (420.0, 300.0),
        );
        assert!(hit(&doc, 120.0, 200.0) && hit(&doc, 380.0, 200.0));
        assert!(!hit(&doc, 415.0, 105.0));
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Subtract,
            (200.0, 150.0),
            (250.0, 250.0),
        );
        assert!(!hit(&doc, 225.0, 200.0));
        assert!(hit(&doc, 260.0, 200.0));
        assert!(!doc.snapshot().dirty);
        assert_eq!(doc.snapshot().stroke_count, 0);
    }

    #[test]
    fn move_translates_every_island_and_hole_without_changing_existing_paint() {
        let mut doc = Document::default();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (100.0, 100.0),
            (300.0, 300.0),
        );
        drag(
            &mut doc,
            SelectionShape::Ellipse,
            SelectionMode::Add,
            (400.0, 100.0),
            (500.0, 200.0),
        );
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Subtract,
            (150.0, 150.0),
            (200.0, 200.0),
        );
        let original = doc.selection().cloned();
        doc.begin(point(110.0, 110.0), Brush::default()).unwrap();
        doc.finish();
        let revision = doc.snapshot().revision;
        doc.begin_selection_edit(
            point(110.0, 110.0),
            SelectionShape::Rectangle,
            SelectionMode::Replace,
        )
        .unwrap();
        doc.extend_selection(point(130.0, 130.0), false);
        doc.extend_selection(point(210.0, 210.0), true);
        assert!(!hit(&doc, 110.0, 110.0));
        assert!(hit(&doc, 210.0, 210.0) && hit(&doc, 550.0, 250.0));
        assert!(!hit(&doc, 275.0, 275.0));
        assert_eq!(doc.visible_strokes().next().unwrap().selection, original);
        assert_eq!(doc.snapshot().revision, revision);
        let loaded = Document::decode(&doc.encode().unwrap()).unwrap();
        assert_eq!(loaded.visible_strokes().next().unwrap().selection, original);
    }

    #[test]
    fn cancel_restores_selection_and_zero_size_modifier_drag_is_a_noop() {
        let mut doc = Document::default();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (100.0, 100.0),
            (300.0, 300.0),
        );
        let original = doc.selection().cloned();
        for mode in [
            SelectionMode::Replace,
            SelectionMode::Add,
            SelectionMode::Subtract,
        ] {
            doc.begin_selection_edit(point(150.0, 150.0), SelectionShape::Ellipse, mode)
                .unwrap();
            doc.extend_selection(point(220.0, 230.0), false);
            assert!(doc.cancel_selection_gesture());
            assert_eq!(doc.selection(), original.as_ref());
            doc.extend_selection(point(250.0, 260.0), true);
            assert_eq!(doc.selection(), original.as_ref());
        }
        drag(
            &mut doc,
            SelectionShape::Ellipse,
            SelectionMode::Add,
            (100.0, 100.0),
            (100.0, 100.0),
        );
        assert_eq!(doc.selection(), original.as_ref());
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (500.0, 400.0),
            (600.0, 500.0),
        );
        assert!(!hit(&doc, 150.0, 150.0));
        assert!(hit(&doc, 550.0, 450.0));
    }

    #[test]
    fn inversion_and_empty_selection_remain_correct_after_subtraction_and_move() {
        let mut doc = Document::default();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Subtract,
            (100.0, 100.0),
            (300.0, 300.0),
        );
        assert!(hit(&doc, 50.0, 50.0) && !hit(&doc, 150.0, 150.0));
        doc.invert_selection().unwrap();
        assert!(!hit(&doc, 50.0, 50.0) && hit(&doc, 150.0, 150.0));
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Replace,
            (150.0, 150.0),
            (200.0, 200.0),
        );
        assert!(!hit(&doc, 120.0, 120.0) && hit(&doc, 320.0, 320.0));
        doc.select_all();
        drag(
            &mut doc,
            SelectionShape::Rectangle,
            SelectionMode::Subtract,
            (0.0, 0.0),
            (960.0, 640.0),
        );
        assert!(doc.selection().is_some());
        assert!(!hit(&doc, 50.0, 50.0) && !hit(&doc, 950.0, 630.0));
    }

    #[test]
    fn legacy_clips_load_and_excessive_or_invalid_regions_are_rejected() {
        let old: Selection = serde_json::from_str(
            r#"{"shape":"ellipse","bounds":[100,100,200,200],"inverted":true}"#,
        )
        .unwrap();
        assert!(old.contains(point(10.0, 10.0)) && !old.contains(point(200.0, 200.0)));
        let mut oversized = Selection::new(SelectionShape::Rectangle, [0.0, 0.0, 10.0, 10.0]);
        for _ in 1..MAX_SELECTION_REGIONS {
            oversized.regions.push(SelectionRegion {
                paint: None,
                points: Vec::new(),
                radius: 0.,
                shape: SelectionShape::Ellipse,
                bounds: [1.0, 1.0, 10.0, 10.0],
                operation: SelectionOperation::Add,
            });
        }
        assert!(oversized.validate().is_ok());
        assert!(oversized.invert(960, 640).is_err());
        oversized.regions.push(oversized.regions[1].clone());
        assert!(
            serde_json::from_slice::<Selection>(&serde_json::to_vec(&oversized).unwrap()).is_err()
        );
        assert!(serde_json::from_str::<Selection>(r#"{"regions":[]}"#).is_err());
    }
}

pub fn segment_distance(p: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0., 1.);
    (p.x - a.x - t * dx).hypot(p.y - a.y - t * dy)
}
impl SelectionRegion {
    pub fn path_data(&self) -> String {
        if self.shape == SelectionShape::Polygon {
            let mut path = format!("M{} {}", self.points[0].x, self.points[0].y);
            for p in &self.points[1..] {
                path.push_str(&format!("L{} {}", p.x, p.y));
            }
            path.push('Z');
            return path;
        }
        let r = self.radius;
        let mut path = String::new();
        for p in &self.points {
            path.push_str(&format!(
                "M{} {}a{r} {r} 0 1 1 {} 0a{r} {r} 0 1 1 {} 0Z",
                p.x + r,
                p.y,
                -2. * r,
                2. * r
            ));
        }
        for pair in self.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let length = (b.x - a.x).hypot(b.y - a.y).max(1e-12);
            let (nx, ny) = ((b.y - a.y) * r / length, -(b.x - a.x) * r / length);
            path.push_str(&format!(
                "M{} {}L{} {}L{} {}L{} {}Z",
                a.x + nx,
                a.y + ny,
                b.x + nx,
                b.y + ny,
                b.x - nx,
                b.y - ny,
                a.x - nx,
                a.y - ny
            ));
        }
        path
    }
}
#[cfg(test)]
mod path_tests {
    use super::*;
    use crate::document::Document;
    fn polygon() -> Vec<Point> {
        vec![
            Point { x: 10., y: 10. },
            Point { x: 50., y: 10. },
            Point { x: 50., y: 20. },
            Point { x: 20., y: 20. },
            Point { x: 20., y: 50. },
            Point { x: 10., y: 50. },
        ]
    }
    #[test]
    fn concave_polygon_and_translation_preserve_shape() {
        let mut doc = Document::default();
        doc.set_path_selection(polygon(), 0., SelectionMode::Replace)
            .unwrap();
        let s = doc.selection().unwrap();
        assert!(s.contains(Point { x: 15., y: 40. }));
        assert!(!s.contains(Point { x: 35., y: 35. }));
        assert!(s.contains(Point { x: 10., y: 30. }));
        let moved = s.translated(100., 50.);
        assert!(moved.contains(Point { x: 115., y: 90. }));
        assert!(!moved.contains(Point { x: 15., y: 40. }));
        let encoded = serde_json::to_string(&moved).unwrap();
        let loaded: Selection = serde_json::from_str(&encoded).unwrap();
        assert_eq!(loaded, moved);
    }
    #[test]
    fn brush_capsules_are_continuous_and_add_subtract_combine() {
        let mut doc = Document::default();
        doc.set_path_selection(
            vec![Point { x: 10., y: 10. }, Point { x: 50., y: 10. }],
            4.,
            SelectionMode::Replace,
        )
        .unwrap();
        assert!(doc.selection().unwrap().contains(Point { x: 30., y: 12. }));
        assert!(!doc.selection().unwrap().contains(Point { x: 30., y: 20. }));
        doc.set_path_selection(vec![Point { x: 30., y: 10. }], 2., SelectionMode::Subtract)
            .unwrap();
        assert!(!doc.selection().unwrap().contains(Point { x: 30., y: 10. }));
        assert!(doc.selection().unwrap().contains(Point { x: 15., y: 10. }));
        doc.set_path_selection(polygon(), 0., SelectionMode::Add)
            .unwrap();
        assert!(doc.selection().unwrap().contains(Point { x: 30., y: 10. }));
    }
    #[test]
    fn path_selection_history_is_atomic_and_does_not_copy_layers() {
        let mut doc = Document::default();
        let before = doc.document_state();
        let mut preview = doc.clone();
        preview
            .set_path_selection(polygon(), 0., SelectionMode::Replace)
            .unwrap();
        assert!(doc
            .commit_path_selection(preview.selection().cloned())
            .unwrap());
        let after = doc.document_state();
        doc.undo();
        assert_eq!(
            serde_json::to_value(doc.document_state()).unwrap(),
            serde_json::to_value(before).unwrap()
        );
        doc.redo();
        assert_eq!(
            serde_json::to_value(doc.document_state()).unwrap(),
            serde_json::to_value(after).unwrap()
        );
        assert!(!doc.commit_path_selection(doc.selection().cloned()).unwrap());
        let mut invalid = doc.selection().unwrap().clone();
        invalid.regions[0].points[0].x = f32::NAN;
        let before = doc.selection().cloned();
        assert!(doc.commit_path_selection(Some(invalid)).is_err());
        assert_eq!(doc.selection().cloned(), before);
    }
    #[test]
    fn rectangle_legacy_serialization_remains_compatible() {
        let legacy =
            r#"{"regions":[{"shape":"rectangle","bounds":[0,0,20,20],"operation":"replace"}]}"#;
        let s: Selection = serde_json::from_str(legacy).unwrap();
        let encoded = serde_json::to_string(&s).unwrap();
        assert!(!encoded.contains("points"));
        assert!(!encoded.contains("radius"));
        assert_eq!(serde_json::from_str::<Selection>(&encoded).unwrap(), s);
    }
}
