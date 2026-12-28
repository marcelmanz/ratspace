use crate::View;
use ratatui::layout::Rect;
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    pub id: u64,
    pub area: Rect,
}

#[derive(Default)]
pub(super) struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
    pub positions: FxHashMap<u64, [f64; 4]>,
}

impl Camera {
    // Fit the viewer's actual world coordinates, including manually moved panes.
    fn fit(&mut self, bounds: Rect, panes: &[u64]) {
        let mut points = panes.iter().filter_map(|id| self.positions.get(id));
        let Some(&[x, y, w, h]) = points.next() else {
            return;
        };
        let [l, t, r, b] = points.fold([x, y, x + w, y + h], |[l, t, r, b], &[x, y, w, h]| {
            [l.min(x), t.min(y), r.max(x + w), b.max(y + h)]
        });
        let (width, height) = (f64::from(bounds.width), f64::from(bounds.height));
        self.zoom = (width / (r - l + 4.))
            .min(height / (b - t + 2.))
            .clamp(0.08, 1.);
        self.x = (width - (l + r) * self.zoom) * 0.5;
        self.y = (height - (t + b) * self.zoom) * 0.5;
    }

    pub fn zoom_at(&mut self, x: f64, y: f64, factor: f64) {
        if self.zoom <= 0. {
            return;
        }
        let new = (self.zoom * factor).clamp(0.08, 4.);
        self.x = x - (x - self.x) * new / self.zoom;
        self.y = y - (y - self.y) * new / self.zoom;
        self.zoom = new;
    }
}

impl View {
    pub(super) fn arrange(&mut self, mut bounds: Rect) {
        self.bounds = bounds;
        bounds.height = bounds.height.saturating_sub(1);
        self.regions.clear();
        let Some(meta) = &self.meta else { return };
        let Some(tab) = meta.tabs.get(self.tab) else {
            return;
        };
        let panes = meta.panes.iter().filter(|p| tab.panes.contains(&p.id));
        let w = panes
            .clone()
            .map(|p| p.area.x.max(0) as u32 + u32::from(p.area.width))
            .max()
            .unwrap_or(1)
            .max(1);
        let h = panes
            .map(|p| p.area.y.max(0) as u32 + u32::from(p.area.height))
            .max()
            .unwrap_or(1)
            .max(1);
        let camera = &mut self.camera;
        if self.space {
            let stride = meta
                .panes
                .iter()
                .map(|p| f64::from(p.area.x) + f64::from(p.area.width))
                .fold(1., f64::max)
                + 8.;
            for pane in &meta.panes {
                camera.positions.entry(pane.id).or_insert_with(|| {
                    let a = pane.space.unwrap_or(pane.area);
                    let offset = if pane.space.is_none() {
                        meta.tabs
                            .iter()
                            .position(|t| t.panes.contains(&pane.id))
                            .unwrap_or_default() as f64
                            * stride
                    } else {
                        0.
                    };
                    [
                        f64::from(a.x) + offset,
                        f64::from(a.y),
                        f64::from(a.width.max(12)),
                        f64::from(a.height.max(5)),
                    ]
                });
            }
            if camera.zoom == 0. {
                camera.fit(bounds, &tab.panes);
            }
        }
        for pane in &meta.panes {
            let r = pane.area;
            let area = if self.space {
                let [x, y, width, height] = camera.positions[&pane.id];
                let x = (x * camera.zoom + camera.x).round();
                let y = (y * camera.zoom + camera.y).round();
                let right = (x + (width * camera.zoom - 1.).max(8.)).min(bounds.width as f64);
                let bottom = (y + (height * camera.zoom - 1.).max(3.)).min(bounds.height as f64);
                Rect::new(
                    x as u16,
                    y as u16,
                    (right - x.max(0.)) as u16,
                    (bottom - y.max(0.)) as u16,
                )
            } else {
                if !tab.panes.contains(&pane.id) {
                    continue;
                }
                let scale = |x: i32, size: u16, max: u32| {
                    (u64::from(x.max(0) as u32) * u64::from(size) / u64::from(max)) as u16
                };
                let x = scale(r.x, bounds.width, w);
                let y = scale(r.y, bounds.height, h);
                Rect::new(
                    x,
                    y,
                    scale(r.x.saturating_add(r.width.into()), bounds.width, w).saturating_sub(x),
                    scale(r.y.saturating_add(r.height.into()), bounds.height, h).saturating_sub(y),
                )
            };
            if area.width >= 3 && area.height >= 3 {
                self.regions.push(Region { id: pane.id, area });
            }
        }
        self.regions.sort_by_key(|r| r.id == self.active);
    }
}

#[test]
fn zoom_preserves_the_world_point_beneath_the_mouse() {
    let mut c = Camera {
        x: -17.,
        y: 32.,
        zoom: 0.5,
        ..Default::default()
    };
    let at = |c: &Camera| ((31. - c.x) / c.zoom, (9. - c.y) / c.zoom);
    let point = at(&c);
    c.zoom_at(31., 9., 1.5);
    assert_eq!(at(&c), point);
}

#[test]
fn reset_camera_finds_a_moved_tab_at_negative_coordinates() {
    let mut c = Camera::default();
    c.positions.insert(1, [-1500., -400., 40., 20.]);
    c.positions.insert(2, [100., 100., 50., 30.]);
    c.fit(Rect::new(0, 0, 100, 40), &[1]);
    assert_eq!((-1480. * c.zoom + c.x, -390. * c.zoom + c.y), (50., 20.));
}
