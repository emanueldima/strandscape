use {
    crate::{
        camera::{Camera, Ray},
        text::{TextLayout, TextSpec},
    },
    glam::{BVec3, Mat2, Mat4, Quat, Vec2, Vec3, Vec3Swizzles, Vec4},
};

pub(crate) struct Scene {
    pub(crate) camera: Camera,
    pub(crate) items: Vec<Item>,
}

pub(crate) struct SceneConfig {
    pub(crate) camera: Camera,
    pub(crate) items: Vec<Item>,
}

pub(crate) struct Hit {
    pub(crate) item: usize,
    pub(crate) point: Vec3,
}

pub(crate) enum Item {
    Mesh(std::rc::Rc<Mesh>),
    Plane(Plane),
    Dot(Dot),
    Sphere(Sphere),
    Tube(Tube),
    Text(Text),
}

#[derive(Clone, Copy)]
pub(crate) struct Transform {
    pub(crate) space: Space,
    // Overlay offsets use pixels along the object's rotated axes, before local scaling.
    pub(crate) offset: Vec2,
    pub(crate) translation: Vec3,
    pub(crate) rotation: Quat,
    pub(crate) scale: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Space {
    World,
    Overlay,
    Hud,
}

pub(crate) struct Mesh {
    pub(crate) triangles: Vec<[MeshVertex; 3]>,
    bounds: [Vec3; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct MeshVertex {
    pub(crate) position: Vec3,
    pub(crate) color: [f32; 4],
}

pub(crate) struct Plane {
    pub(crate) transform: Transform,
    pub(crate) size: Vec2,
    pub(crate) color: [f32; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct Dot {
    pub(crate) transform: Transform,
    pub(crate) radius: f32,
    pub(crate) color: [f32; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct Sphere {
    pub(crate) center: Vec3,
    // Part of the center's height that shrinks as the camera zooms in.
    pub(crate) lift: f32,
    // CSS pixels; the renderer reconstructs surface relief at the anchor's depth.
    pub(crate) radius: f32,
    pub(crate) color: [f32; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct Tube {
    pub(crate) start: Vec3,
    pub(crate) end: Vec3,
    // Shrinking heights of the start and end, as for spheres.
    pub(crate) lifts: [f32; 2],
    // CSS pixels along the entire projected centerline.
    pub(crate) radius: f32,
    pub(crate) color: [f32; 4],
}

pub(crate) struct Text {
    pub(crate) transform: Transform,
    pub(crate) spec: TextSpec,
    pub(crate) color: [f32; 4],
    pub(crate) background: Option<[f32; 4]>,
    // Set for map labels, which the renderer hides when they would overlap.
    pub(crate) label: Option<MapLabel>,
    // Filled in by the renderer; hidden labels have none and cannot be picked.
    pub(crate) layout: Option<TextLayout>,
}

#[derive(Clone, Copy)]
pub(crate) struct MapLabel {
    // Lower is more important.
    pub(crate) rank: u32,
    pub(crate) anchor: Anchor,
    // Drawn only while the label is shown.
    pub(crate) dot: Option<Dot>,
}

// The part of a label that sits on its point. Only top-left labels can be picked.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Anchor {
    TopLeft,
    // Middle of the left edge.
    Left,
    Center,
}

impl Scene {
    pub(crate) fn new(config: SceneConfig) -> Self {
        Self {
            camera: config.camera,
            items: config.items,
        }
    }

    pub(crate) fn zoom_at(&mut self, point: Vec2, viewport: Vec2, scroll: f32) {
        if !viewport.is_finite() || viewport.min_element() <= 0.0 {
            return;
        }
        let Some(ray) = self.camera.ray(point, viewport.x / viewport.y) else {
            return;
        };
        let Some(projection) = self.camera.clip_from_world(viewport.x / viewport.y) else {
            return;
        };

        let visible = |distance: f32| {
            let anchor = ray.origin + ray.direction * distance;
            let clip = projection * anchor.extend(1.0);
            (clip.is_finite() && clip.w > 0.0 && clip.z >= 0.0 && clip.z <= clip.w)
                .then_some((distance, anchor))
        };

        // Anchor to visible terrain or water, ignoring events, labels, and the HUD.
        // Where no tile is drawn, use sea level, at height zero.
        let anchor = self
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Mesh(mesh) => visible(mesh.hit(&ray)?),
                Item::Plane(_) => visible(item.hit(&ray, Space::World)?),
                _ => None,
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .or_else(|| visible(-ray.origin.y / ray.direction.y));
        match anchor {
            Some((_, anchor)) => self.camera.zoom_at(scroll, anchor),
            None => self.camera.zoom(scroll),
        }
    }

    pub(crate) fn pick(
        &self,
        point: Vec2,
        viewport: Vec2,
        eligible: impl Fn(usize) -> bool,
    ) -> Option<Hit> {
        if !point.is_finite() || !viewport.is_finite() || viewport.min_element() <= 0.0 {
            return None;
        }

        // HUD coordinates use CSS pixels from the top-left, with Y pointing up.
        let hud_ray = Ray {
            origin: Vec3::new(
                (point.x + 1.0) * viewport.x * 0.5,
                (point.y - 1.0) * viewport.y * 0.5,
                1.0,
            ),
            direction: -Vec3::Z,
        };
        let hud_hit = self
            .items
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, item)| {
                item.hit(&hud_ray, Space::Hud).map(|distance| Hit {
                    item: index,
                    point: hud_ray.origin + hud_ray.direction * distance,
                })
            });
        if hud_hit.is_some() {
            return hud_hit;
        }

        let projection = self.camera.clip_from_world(viewport.x / viewport.y)?;
        let overlay_hit = self
            .items
            .iter()
            .enumerate()
            .filter(|(index, _)| eligible(*index))
            .filter_map(|(index, item)| {
                item.overlay_hit(point, projection, viewport)
                    .map(|(depth, anchor)| (index, depth, anchor))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(item, _, point)| Hit { item, point });
        if overlay_hit.is_some() {
            return overlay_hit;
        }

        let ray = self.camera.ray(point, viewport.x / viewport.y)?;
        self.items
            .iter()
            .enumerate()
            .filter(|(index, _)| eligible(*index))
            .filter_map(|(index, item)| {
                let point = match item {
                    Item::Sphere(sphere) => sphere
                        .lifted(self.camera.lift_scale())
                        .hit(point, projection, viewport)?,
                    _ => ray.origin + ray.direction * item.hit(&ray, Space::World)?,
                };
                point.is_finite().then_some(Hit { item: index, point })
            })
            .min_by(|a, b| {
                let depth = |hit: &Hit| (projection * hit.point.extend(1.0)).w;
                depth(a).total_cmp(&depth(b))
            })
    }
}

impl MeshVertex {
    fn mix(&self, other: &Self, share: f32) -> Self {
        Self {
            position: self.position.lerp(other.position, share),
            color: std::array::from_fn(|channel| {
                self.color[channel] + (other.color[channel] - self.color[channel]) * share
            }),
        }
    }
}

impl Mesh {
    pub(crate) fn new(triangles: Vec<[MeshVertex; 3]>) -> Self {
        let bounds = triangles.iter().flatten().fold(
            [Vec3::INFINITY, Vec3::NEG_INFINITY],
            |[min, max], vertex| [min.min(vertex.position), max.max(vertex.position)],
        );
        Self { triangles, bounds }
    }

    // Cut out the part between two ground (x, z) corners, interpolating along the cut.
    pub(crate) fn crop(&self, [min, max]: [Vec2; 2]) -> Self {
        let mut triangles = Vec::new();
        for triangle in &self.triangles {
            let [a, b, c] = triangle.map(|vertex| vertex.position.xz());
            let low = a.min(b).min(c);
            let high = a.max(b).max(c);
            if low.cmpge(max).any() || high.cmple(min).any() {
                continue;
            }
            if low.cmpge(min).all() && high.cmple(max).all() {
                triangles.push(*triangle);
                continue;
            }

            // Cut along one side at a time, keeping the inner part as a convex polygon.
            let mut polygon = triangle.to_vec();
            for (normal, limit) in [
                (Vec2::X, min.x),
                (Vec2::NEG_X, -max.x),
                (Vec2::Y, min.y),
                (Vec2::NEG_Y, -max.y),
            ] {
                let inside = |vertex: &MeshVertex| normal.dot(vertex.position.xz()) - limit;
                let mut kept = Vec::with_capacity(polygon.len() + 1);
                for (index, start) in polygon.iter().enumerate() {
                    let end = &polygon[(index + 1) % polygon.len()];
                    let [from, to] = [inside(start), inside(end)];
                    if from >= 0.0 {
                        kept.push(*start);
                    }
                    if (from < 0.0) != (to < 0.0) {
                        kept.push(start.mix(end, from / (from - to)));
                    }
                }
                polygon = kept;
            }
            for index in 2..polygon.len() {
                triangles.push([polygon[0], polygon[index - 1], polygon[index]]);
            }
        }
        Self::new(triangles)
    }

    // Report whether the bounding box may be on screen; boxes near a corner can pass unseen.
    pub(crate) fn visible(&self, clip_from_world: Mat4) -> bool {
        let [min, max] = self.bounds;
        let corners: [Vec4; 8] = std::array::from_fn(|index| {
            let upper = BVec3::new(index & 1 != 0, index & 2 != 0, index & 4 != 0);
            clip_from_world * Vec3::select(upper, max, min).extend(1.0)
        });

        // Reject only when every corner lies outside the same clip plane.
        let outside: [fn(&Vec4) -> bool; 6] = [
            |p| p.x < -p.w,
            |p| p.x > p.w,
            |p| p.y < -p.w,
            |p| p.y > p.w,
            |p| p.z < 0.0,
            |p| p.z > p.w,
        ];
        !outside.iter().any(|plane| corners.iter().all(plane))
    }

    fn hit(&self, ray: &Ray) -> Option<f32> {
        // Skip whole tiles away from the ray; each holds over 100,000 triangles.
        if !self.crosses_bounds(ray) {
            return None;
        }

        // Test both triangle faces; the nearest positive hit is the visible surface.
        self.triangles
            .iter()
            .filter_map(|triangle| {
                let [a, b, c] = triangle.map(|vertex| vertex.position);
                let edge = b - a;
                let other = c - a;
                let cross = ray.direction.cross(other);
                let determinant = edge.dot(cross);
                // Only a parallel ray gives zero; tiny faces of deep zooms come close.
                if determinant == 0.0 {
                    return None;
                }
                let offset = ray.origin - a;
                let u = offset.dot(cross) / determinant;
                if !(0.0..=1.0).contains(&u) {
                    return None;
                }
                let cross = offset.cross(edge);
                let v = ray.direction.dot(cross) / determinant;
                if v < 0.0 || u + v > 1.0 {
                    return None;
                }
                let distance = other.dot(cross) / determinant;
                (distance.is_finite() && distance > 0.0).then_some(distance)
            })
            .min_by(f32::total_cmp)
    }

    // Report whether the ray passes through the bounding box ahead of its origin.
    fn crosses_bounds(&self, ray: &Ray) -> bool {
        let [min, max] = self.bounds;
        // Pad for rounding, so flat meshes and edge hits are never lost.
        let margin = BOUNDS_MARGIN * min.abs().max(max.abs()).max(ray.origin.abs()).max_element();

        // Intersect the ray's spans between each pair of opposite box sides.
        let mut near = 0.0_f32;
        let mut far = f32::INFINITY;
        for axis in 0..3 {
            let low = min[axis] - margin - ray.origin[axis];
            let high = max[axis] + margin - ray.origin[axis];
            if ray.direction[axis] == 0.0 {
                // A parallel ray stays between the sides or never enters.
                if low > 0.0 || high < 0.0 {
                    return false;
                }
                continue;
            }
            let [a, b] = [low, high].map(|offset| offset / ray.direction[axis]);
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
        near <= far
    }
}

// Relative to the largest coordinate involved.
const BOUNDS_MARGIN: f32 = 1e-5;

impl Item {
    fn hit(&self, ray: &Ray, space: Space) -> Option<f32> {
        let (transform, min, max) = self.bounds()?;
        if transform.space != space {
            return None;
        }

        // Preserve the ray parameter while testing the plane in its local bounds.
        let local_from_world = transform.matrix().inverse();
        let origin = local_from_world.transform_point3(ray.origin);
        let direction = local_from_world.transform_vector3(ray.direction);
        if direction.z.abs() <= f32::EPSILON {
            return None;
        }

        let distance = -origin.z / direction.z;
        if !distance.is_finite() || distance <= 0.0 {
            return None;
        }

        let point = (origin + direction * distance).truncate();
        self.contains(point, min, max).then_some(distance)
    }

    fn overlay_hit(&self, point: Vec2, projection: Mat4, viewport: Vec2) -> Option<(f32, Vec3)> {
        let (transform, min, max) = self.bounds()?;
        if transform.space != Space::Overlay {
            return None;
        }
        let clip = transform.clip_from_local(projection, viewport);
        let origin = clip.w_axis;
        if origin.w <= 0.0 || origin.z != 0.0 {
            return None;
        }

        // Invert the drawing basis so zoom, tilt, and label offsets share hit bounds.
        let basis = Mat2::from_cols(
            clip.x_axis.truncate().truncate(),
            clip.y_axis.truncate().truncate(),
        );
        if !basis.is_finite() || basis.determinant() == 0.0 {
            return None;
        }
        let local = basis.inverse() * (point * origin.w - origin.truncate().truncate());
        (local.is_finite() && self.contains(local, min, max))
            .then_some((origin.w, transform.translation))
    }

    fn bounds(&self) -> Option<(Transform, Vec2, Vec2)> {
        match self {
            Self::Plane(plane) => Some((plane.transform, -plane.size * 0.5, plane.size * 0.5)),
            Self::Dot(dot) => Some((
                dot.transform,
                Vec2::splat(-dot.radius),
                Vec2::splat(dot.radius),
            )),
            Self::Text(text) => {
                text.background?;
                let layout = text.layout.as_ref()?;
                if layout.bounds.contains(&0.0) {
                    return None;
                }
                let [min, max] = layout.pane_bounds().map(Vec2::from_array);
                Some((text.transform, min, max))
            }
            _ => None,
        }
    }

    fn contains(&self, point: Vec2, min: Vec2, max: Vec2) -> bool {
        match self {
            Self::Dot(dot) => point.length_squared() <= dot.radius * dot.radius,
            _ => point.cmpge(min).all() && point.cmple(max).all(),
        }
    }
}

impl Sphere {
    // Place the sphere at the camera's current `lift_scale`.
    pub(crate) fn lifted(mut self, scale: f32) -> Self {
        self.center.y -= self.lift * (1.0 - scale);
        self
    }

    pub(crate) fn project(&self, projection: Mat4, viewport: Vec2) -> Option<(Vec4, f32)> {
        let center = projection * self.center.extend(1.0);
        if !center.is_finite()
            || center.w <= 0.0
            || center.z < 0.0
            || center.z > center.w
            || !self.radius.is_finite()
            || self.radius <= 0.0
            || !viewport.is_finite()
            || viewport.min_element() <= 0.0
        {
            return None;
        }

        // Convert pixel relief to world depth without scaling the projected circle.
        let focal = projection.row(1).truncate().length();
        let radius = self.radius * 2.0 * center.w / (viewport.y * focal);
        (radius.is_finite() && radius > 0.0).then_some((center, radius))
    }

    fn hit(&self, point: Vec2, projection: Mat4, viewport: Vec2) -> Option<Vec3> {
        let (center, radius) = self.project(projection, viewport)?;
        let local =
            (point - center.truncate().truncate() / center.w) * viewport / (self.radius * 2.0);
        let height = 1.0 - local.length_squared();
        if !height.is_finite() || height < 0.0 {
            return None;
        }

        // Match the shader's hemisphere normal and surface depth for occlusion ordering.
        let right = projection.row(0).truncate().normalize();
        let up = projection.row(1).truncate().normalize();
        let normal = right * local.x + up * local.y + right.cross(up) * height.sqrt();
        let surface = self.center + normal * radius;
        let clip = projection * surface.extend(1.0);
        (clip.z >= 0.0 && clip.z <= clip.w).then_some(surface)
    }
}

impl Tube {
    // Place both ends at the camera's current `lift_scale`.
    pub(crate) fn lifted(mut self, scale: f32) -> Self {
        self.start.y -= self.lifts[0] * (1.0 - scale);
        self.end.y -= self.lifts[1] * (1.0 - scale);
        self
    }
}

impl Transform {
    pub(crate) fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }

    pub(crate) fn clip_from_local(self, clip_from_world: Mat4, viewport: Vec2) -> Mat4 {
        if self.space == Space::Overlay {
            let mut anchor = clip_from_world * self.translation.extend(1.0);
            if !anchor.is_finite() || anchor.w <= 0.0 || anchor.z < 0.0 || anchor.z > anchor.w {
                // Put all vertices beyond the far plane when their anchor is hidden.
                return Mat4::from_cols(
                    Vec4::ZERO,
                    Vec4::ZERO,
                    Vec4::ZERO,
                    Vec4::new(0.0, 0.0, 2.0, 1.0),
                );
            }

            // Strip focal scaling from camera axes; retain map rotation and foreshortening.
            let right = clip_from_world.row(0).truncate().normalize();
            let up = clip_from_world.row(1).truncate().normalize();
            let [x, y] = [self.rotation * Vec3::X, self.rotation * Vec3::Y].map(|axis| {
                let offset = Vec2::new(right.dot(axis), up.dot(axis)) * 2.0 / viewport * anchor.w;
                offset.extend(0.0).extend(0.0)
            });
            anchor.z = 0.0;
            anchor += x * self.offset.x + y * self.offset.y;
            return Mat4::from_cols(x * self.scale.x, y * self.scale.y, Vec4::ZERO, anchor);
        }
        let projection = match self.space {
            Space::World => clip_from_world,
            Space::Overlay => unreachable!(),
            // Depth zero keeps HUD text in front of world geometry.
            Space::Hud => Mat4::from_scale_rotation_translation(
                Vec3::new(2.0 / viewport.x, 2.0 / viewport.y, 0.0),
                Quat::IDENTITY,
                Vec3::new(-1.0, 1.0, 0.0),
            ),
        };
        projection * self.matrix()
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{camera::CameraConfig, text::FontId},
    };

    #[test]
    fn lifted_events_stay_in_view() {
        // Look obliquely at an event 1.6 units above the ground, then zoom far below it.
        let mut scene = Scene::new(SceneConfig {
            camera: Camera::new(CameraConfig {
                position: Vec3::new(0.0, 12.0, 9.0),
                focus: Vec3::ZERO,
                vertical_fov: 45.0_f32.to_radians(),
                near: 0.1,
                far: 100.0,
            }),
            items: vec![Item::Sphere(Sphere {
                center: Vec3::Y * 1.6,
                lift: 1.6,
                radius: 4.0,
                color: [1.0; 4],
            })],
        });
        let viewport = Vec2::new(800.0, 600.0);
        let project = |scene: &Scene| {
            let clip = scene.camera.clip_from_world(4.0 / 3.0).unwrap();
            let Item::Sphere(sphere) = &scene.items[0] else {
                unreachable!()
            };
            let sphere = sphere.lifted(scene.camera.lift_scale());
            clip.project_point3(sphere.center).truncate()
        };
        let before = project(&scene);
        assert!(scene.pick(before, viewport, |_| true).is_some());

        scene.camera.zoom(-100_000.0);
        assert!(project(&scene).abs_diff_eq(before, 0.001));
        assert!(scene.pick(before, viewport, |_| true).is_some());
    }

    #[test]
    fn crops_to_bounds() {
        // Height and red both equal x, over a square from 0 to 4.
        let vertex = |x: f32, z: f32| MeshVertex {
            position: Vec3::new(x, x, z),
            color: [x, 0.0, 0.0, 1.0],
        };
        let [a, b, c, d] = [
            vertex(0.0, 0.0),
            vertex(4.0, 0.0),
            vertex(4.0, 4.0),
            vertex(0.0, 4.0),
        ];
        let mesh = Mesh::new(vec![[a, b, c], [a, c, d]]);
        let area = |mesh: &Mesh| -> f32 {
            mesh.triangles
                .iter()
                .map(|triangle| {
                    let [a, b, c] = triangle.map(|vertex| vertex.position.xz());
                    (b - a).perp_dot(c - a).abs() * 0.5
                })
                .sum()
        };
        let [min, max] = [Vec2::new(1.0, 0.5), Vec2::new(3.0, 2.0)];
        let crop = mesh.crop([min, max]);
        assert!((area(&crop) - 3.0).abs() < 1e-5);
        for vertex in crop.triangles.iter().flatten() {
            let point = vertex.position.xz();
            assert!(point.cmpge(min).all() && point.cmple(max).all());
            assert!((vertex.position.y - vertex.position.x).abs() < 1e-5);
            assert!((vertex.color[0] - vertex.position.x).abs() < 1e-5);
        }

        // Bounds around the mesh change nothing; bounds beside it leave nothing.
        let whole = mesh.crop([Vec2::splat(-1.0), Vec2::splat(5.0)]);
        assert_eq!(whole.triangles, mesh.triangles);
        assert!(
            mesh.crop([Vec2::splat(4.0), Vec2::splat(5.0)])
                .triangles
                .is_empty()
        );
    }

    #[test]
    fn culls_meshes_outside_view() {
        // Look down at the origin from 10 units, seeing about 4 units each way.
        let camera = Camera::new(CameraConfig {
            position: Vec3::Y * 10.0,
            focus: Vec3::ZERO,
            vertical_fov: 45.0_f32.to_radians(),
            near: 0.1,
            far: 100.0,
        });
        let clip = camera.clip_from_world(1.0).unwrap();
        let visible = |center: Vec3, size: f32| {
            let corners = [Vec3::new(-1.0, 0.0, -1.0), Vec3::X, Vec3::Z];
            Mesh::new(vec![corners.map(|corner| MeshVertex {
                position: center + corner * size,
                color: [1.0; 4],
            })])
            .visible(clip)
        };
        assert!(visible(Vec3::ZERO, 1.0));
        // Partly visible, and larger than the view with every corner outside it.
        assert!(visible(Vec3::X * 4.5, 1.0));
        assert!(visible(Vec3::ZERO, 50.0));
        for direction in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z] {
            assert!(!visible(direction * 8.0, 1.0));
        }
        // Behind the camera and beyond the far plane.
        assert!(!visible(Vec3::Y * 20.0, 1.0));
        assert!(!visible(Vec3::Y * -200.0, 1.0));
    }

    #[test]
    fn ray_skips_distant_meshes() {
        // A flat quad, such as water, and a sloping one, such as terrain.
        for slope in [0.0, 0.5] {
            let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]]
                .map(|[x, z]| Vec3::new(x, 0.3 + x * slope, z));
            let mesh = Mesh::new(
                [[0, 1, 2], [0, 2, 3]]
                    .map(|face| {
                        face.map(|index: usize| MeshVertex {
                            position: corners[index],
                            color: [1.0; 4],
                        })
                    })
                    .to_vec(),
            );

            // Every point on the quad stays hittable, including edges and vertical rays,
            // which run parallel to the box sides.
            for origin in [
                Vec3::new(0.0, 20.0, 0.0),
                Vec3::new(7.0, 9.0, -13.0),
                Vec3::new(-15.0, 2.0, 0.0),
            ] {
                for step in 0..=100 {
                    let [x, z] = [step % 10, step / 10].map(|i| i as f32 * 0.2 - 1.0);
                    let target = Vec3::new(x, 0.3 + x * slope, z);
                    let direction = (target - origin).normalize();
                    assert!(mesh.crosses_bounds(&Ray { origin, direction }));
                    let origin = target + Vec3::Y * 20.0;
                    let direction = Vec3::NEG_Y;
                    assert!(mesh.crosses_bounds(&Ray { origin, direction }));
                }
            }

            // Beside the quad, and pointing away from it.
            for (origin, direction) in [
                (Vec3::new(1.5, 20.0, 0.0), Vec3::NEG_Y),
                (Vec3::new(0.0, 20.0, -1.5), Vec3::NEG_Y),
                (Vec3::new(0.0, 20.0, 0.0), Vec3::Y),
                (
                    Vec3::new(0.0, 20.0, 0.0),
                    Vec3::new(1.0, -1.0, 0.0).normalize(),
                ),
            ] {
                assert!(!mesh.crosses_bounds(&Ray { origin, direction }));
            }
        }
    }

    #[test]
    fn zoom_keeps_water_point() {
        let water = plane(
            Vec3::ZERO,
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            Vec3::splat(10.0),
        );
        check_map_zoom(vec![water], 0.0, 0.0);
    }

    #[test]
    fn zoom_keeps_terrain_point() {
        let mut items = vec![plane(
            Vec3::ZERO,
            Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
            Vec3::splat(10.0),
        )];
        for height in [0.8, 0.4] {
            let vertices = [
                Vec3::new(-10.0, height - 0.4, -10.0),
                Vec3::new(10.0, height + 0.4, -10.0),
                Vec3::new(10.0, height + 0.4, 10.0),
                Vec3::new(-10.0, height - 0.4, 10.0),
            ];
            items.push(Item::Mesh(
                Mesh::new(
                    [[0, 1, 2], [0, 2, 3]]
                        .map(|indices| {
                            indices.map(|index| MeshVertex {
                                position: vertices[index],
                                color: [1.0; 4],
                            })
                        })
                        .to_vec(),
                )
                .into(),
            ));
        }
        check_map_zoom(items, 0.8, 0.04);
    }

    #[test]
    fn zoom_keeps_empty_point() {
        // No tile is ready beneath the cursor.
        check_map_zoom(Vec::new(), 0.0, 0.0);
    }

    #[test]
    fn ray_hits_tiny_triangles() {
        // About the size of a terrain face at zoom 10, seen from the closest view.
        let size = 0.00004;
        let distance = 0.02;
        let corners = [Vec3::ZERO, Vec3::X * size, Vec3::NEG_Z * size];
        let mesh = Mesh::new(vec![corners.map(|position| MeshVertex {
            position,
            color: [1.0; 4],
        })]);
        let hit = mesh.hit(&Ray {
            origin: Vec3::new(size * 0.25, distance, -size * 0.25),
            direction: Vec3::NEG_Y,
        });
        assert!(hit.is_some_and(|hit| (hit - distance).abs() < 1e-6));
    }

    #[test]
    fn zoom_miss_is_centered() {
        let mut expected = scene(Vec::new());
        let mut scene = scene(vec![plane(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE)]);
        expected.camera.zoom(-350.0);
        scene.zoom_at(Vec2::splat(0.8), Vec2::new(800.0, 600.0), -350.0);
        assert_eq!(
            scene.camera.clip_from_world(1.0),
            expected.camera.clip_from_world(1.0)
        );
    }

    #[test]
    fn picks_nearest_plane() {
        for depths in [[0.0, 2.0], [2.0, 0.0]] {
            let items = depths
                .into_iter()
                .map(|z| {
                    plane(
                        Vec3::new(0.0, 0.0, z),
                        Quat::IDENTITY,
                        Vec3::new(1.0, 1.0, if z == 0.0 { 100.0 } else { 0.1 }),
                    )
                })
                .collect();
            let scene = scene(items);
            let hit = scene
                .pick(Vec2::new(0.1, 0.1), Vec2::new(1600.0, 1000.0), |_| true)
                .unwrap();
            assert!(hit.point.abs_diff_eq(Vec3::new(0.64, 0.4, 2.0), TOLERANCE));
            assert_eq!(depths[hit.item], 2.0);
        }
    }

    #[test]
    fn overlays_keep_pixel_size() {
        for viewport in [Vec2::new(800.0, 600.0), Vec2::new(600.0, 900.0)] {
            for orbit in [Vec2::ZERO, Vec2::new(0.12, 0.1)] {
                let mut scene = scene(Vec::new());
                scene.camera.orbit(orbit);
                let transform = Transform {
                    space: Space::Overlay,
                    offset: Vec2::ZERO,
                    translation: Vec3::new(0.3, 0.2, 0.4),
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                };
                let mut expected = None;
                for scroll in [0.0, -500.0, 900.0] {
                    scene.camera.zoom(scroll);
                    let projection = scene
                        .camera
                        .clip_from_world(viewport.x / viewport.y)
                        .unwrap();
                    let clip = transform.clip_from_local(projection, viewport);
                    let center = clip.project_point3(Vec3::ZERO);
                    let anchor = projection.project_point3(transform.translation);
                    assert!(center.truncate().abs_diff_eq(anchor.truncate(), TOLERANCE));
                    assert_eq!(center.z, 0.0);

                    let offsets = [Vec3::X * 8.0, Vec3::Y * 12.0].map(|local| {
                        (clip.project_point3(local) - center).truncate() * viewport * 0.5
                    });
                    if orbit == Vec2::ZERO {
                        assert!((offsets[0].length() - 8.0).abs() < TOLERANCE);
                        assert!((offsets[1].length() - 12.0).abs() < TOLERANCE);
                    }
                    if let Some(expected) = expected {
                        for (offset, expected) in offsets.into_iter().zip(expected) {
                            assert!(offset.abs_diff_eq(expected, TOLERANCE));
                        }
                    }
                    expected = Some(offsets);
                }
            }
        }
    }

    #[test]
    fn picks_pixel_sphere_bounds() {
        let viewport = Vec2::new(800.0, 600.0);
        let mut scene = scene(vec![Item::Sphere(Sphere {
            lift: 0.0,
            center: Vec3::ZERO,
            radius: 4.0,
            color: [1.0; 4],
        })]);
        for scroll in [0.0, -500.0, 900.0] {
            scene.camera.zoom(scroll);
            for (offset, inside) in [
                (Vec2::new(3.5, 0.0), true),
                (Vec2::new(4.5, 0.0), false),
                (Vec2::splat(3.0), false),
            ] {
                assert_eq!(
                    scene
                        .pick(offset * 2.0 / viewport, viewport, |_| true)
                        .is_some(),
                    inside
                );
            }
        }
    }

    #[test]
    fn picks_pixel_overlay_bounds() {
        let viewport = Vec2::new(800.0, 600.0);
        let mut scene = scene(vec![Item::Dot(Dot {
            transform: Transform {
                space: Space::Overlay,
                offset: Vec2::ZERO,
                translation: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            },
            radius: 4.0,
            color: [1.0; 4],
        })]);
        for scroll in [0.0, -500.0, 900.0] {
            scene.camera.zoom(scroll);
            for (offset, inside) in [
                (Vec2::new(3.5, 0.0), true),
                (Vec2::new(4.5, 0.0), false),
                (Vec2::splat(3.0), false),
            ] {
                assert_eq!(
                    scene
                        .pick(offset * 2.0 / viewport, viewport, |_| true)
                        .is_some(),
                    inside
                );
            }
        }
    }

    #[test]
    fn overlays_clip_hidden_anchors() {
        let viewport = Vec2::new(800.0, 600.0);
        for (z, visible) in [(0.0, true), (7.0, false), (5.95, false), (-100.0, false)] {
            let transform = Transform {
                space: Space::Overlay,
                offset: Vec2::ZERO,
                translation: Vec3::Z * z,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            };
            let scene = scene(vec![Item::Dot(Dot {
                transform,
                radius: 4.0,
                color: [1.0; 4],
            })]);
            let clip = transform.clip_from_local(
                scene
                    .camera
                    .clip_from_world(viewport.x / viewport.y)
                    .unwrap(),
                viewport,
            );
            let center = clip.project_point3(Vec3::ZERO);
            assert_eq!(center.z == 0.0, visible);
            assert_eq!(
                scene.pick(Vec2::ZERO, viewport, |_| true).is_some(),
                visible
            );
        }
    }

    #[test]
    fn picks_overlay_before_world() {
        let viewport = Vec2::new(800.0, 600.0);
        let mut scene = scene(vec![
            plane(Vec3::Z * 2.0, Quat::IDENTITY, Vec3::ONE),
            Item::Dot(Dot {
                transform: Transform {
                    space: Space::Overlay,
                    offset: Vec2::ZERO,
                    translation: Vec3::ZERO,
                    rotation: Quat::IDENTITY,
                    scale: Vec3::ONE,
                },
                radius: 1.0,
                color: [1.0, 1.0, 1.0, 0.5],
            }),
        ]);
        let hit = scene.pick(Vec2::ZERO, viewport, |_| true).unwrap();
        assert_eq!(hit.item, 1);
        assert!(hit.point.abs_diff_eq(Vec3::ZERO, TOLERANCE));
        assert_eq!(
            scene
                .pick(Vec2::ZERO, viewport, |index| index == 0)
                .unwrap()
                .item,
            0
        );

        let corner = scene
            .camera
            .clip_from_world(viewport.x / viewport.y)
            .unwrap()
            .project_point3(Vec3::new(0.8, 0.8, 0.0))
            .truncate();
        assert_eq!(scene.pick(corner, viewport, |_| true).unwrap().item, 0);
        let mut hud = plane(
            Vec3::new(viewport.x * 0.5, -viewport.y * 0.5, 0.0),
            Quat::IDENTITY,
            Vec3::ONE,
        );
        let Item::Plane(ref mut pane) = hud else {
            unreachable!()
        };
        pane.transform.space = Space::Hud;
        scene.items.push(hud);
        assert_eq!(scene.pick(Vec2::ZERO, viewport, |_| true).unwrap().item, 2);
    }

    #[test]
    fn filters_world_candidates() {
        let scene = scene(vec![
            plane(Vec3::Z * 2.0, Quat::IDENTITY, Vec3::ONE),
            Item::Sphere(Sphere {
                lift: 0.0,
                center: Vec3::ZERO,
                radius: 1.0,
                color: [1.0; 4],
            }),
            Item::Mesh(
                Mesh::new(vec![
                    [
                        Vec3::new(-1.0, -1.0, 3.0),
                        Vec3::new(1.0, -1.0, 3.0),
                        Vec3::new(0.0, 1.0, 3.0),
                    ]
                    .map(|position| MeshVertex {
                        position,
                        color: [1.0; 4],
                    }),
                ])
                .into(),
            ),
        ]);
        let viewport = Vec2::new(800.0, 600.0);
        assert_eq!(
            scene
                .pick(Vec2::ZERO, viewport, |index| index == 0)
                .unwrap()
                .item,
            0
        );
        assert_eq!(
            scene
                .pick(Vec2::ZERO, viewport, |index| index == 1)
                .unwrap()
                .item,
            1
        );
        assert!(scene.pick(Vec2::ZERO, viewport, |_| false).is_none());
        assert!(
            scene
                .pick(Vec2::ZERO, viewport, |index| index == 2)
                .is_none()
        );
    }

    #[test]
    fn picks_transformed_bounds() {
        let item = plane(
            Vec3::new(1.0, 0.4, 1.0),
            Quat::from_rotation_y(0.45) * Quat::from_rotation_x(0.25),
            Vec3::new(2.0, 0.75, 3.0),
        );
        let Item::Plane(ref plane) = item else {
            unreachable!()
        };
        let transform = plane.transform.matrix();
        let scene = scene(vec![item]);
        let projection = scene.camera.clip_from_world(1.6).unwrap();
        let target = transform.transform_point3(Vec3::new(0.4, -0.3, 0.0));
        let point = projection.project_point3(target).truncate();
        assert!(
            scene
                .pick(point, Vec2::new(1600.0, 1000.0), |_| true)
                .unwrap()
                .point
                .abs_diff_eq(target, TOLERANCE)
        );

        let outside = transform.transform_point3(Vec3::new(1.2, 0.0, 0.0));
        let point = projection.project_point3(outside).truncate();
        assert!(
            scene
                .pick(point, Vec2::new(1600.0, 1000.0), |_| true)
                .is_none()
        );
    }

    #[test]
    fn picks_spheres_from_any_angle() {
        let viewport = Vec2::new(800.0, 600.0);
        let mut scene = scene(vec![Item::Sphere(Sphere {
            lift: 0.0,
            center: Vec3::ZERO,
            radius: 4.0,
            color: [1.0; 4],
        })]);
        for orbit in [Vec2::ZERO, Vec2::new(0.5, 0.0), Vec2::new(0.25, 0.2)] {
            scene.camera.orbit(orbit);
            let ray = scene
                .camera
                .ray(Vec2::ZERO, viewport.x / viewport.y)
                .unwrap();
            let hit = scene.pick(Vec2::ZERO, viewport, |_| true).unwrap();
            // A 90-degree field of view spans twice the camera depth in world units.
            let radius = ray.origin.length() * 8.0 / viewport.y;
            assert_eq!(hit.item, 0);
            assert!((hit.point.length() - radius).abs() < TOLERANCE);
            assert!(
                (ray.origin.distance(hit.point) - (ray.origin.length() - radius)).abs() < TOLERANCE
            );
            assert!(scene.pick(Vec2::splat(0.9), viewport, |_| true).is_none());
        }
    }

    #[test]
    fn sphere_surface_and_occlusion() {
        // A larger rear sphere can have the nearest surface despite its center depth.
        let mut scene = scene(vec![
            Item::Sphere(Sphere {
                lift: 0.0,
                center: Vec3::ZERO,
                radius: 40.0,
                color: [1.0; 4],
            }),
            Item::Sphere(Sphere {
                lift: 0.0,
                center: Vec3::Z * 0.5,
                radius: 2.0,
                color: [1.0; 4],
            }),
        ]);
        let viewport = Vec2::new(800.0, 600.0);
        let hit = scene.pick(Vec2::ZERO, viewport, |_| true).unwrap();
        assert_eq!(hit.item, 0);
        assert!((hit.point.z - 0.8).abs() < TOLERANCE);
        scene
            .items
            .push(plane(Vec3::Z * 2.0, Quat::IDENTITY, Vec3::ONE));
        assert_eq!(scene.pick(Vec2::ZERO, viewport, |_| true).unwrap().item, 2);
    }

    #[test]
    fn picks_round_dot_bounds() {
        let viewport = Vec2::new(800.0, 600.0);
        for space in [Space::World, Space::Overlay, Space::Hud] {
            let transform = Transform {
                space,
                offset: Vec2::ZERO,
                translation: if space == Space::Hud {
                    Vec3::new(120.0, -126.0, 0.0)
                } else {
                    Vec3::new(1.0, 0.4, 1.0)
                },
                rotation: Quat::from_rotation_z(0.3),
                scale: if space == Space::Hud {
                    Vec3::splat(20.0)
                } else {
                    Vec3::ONE
                },
            };
            let scene = scene(vec![Item::Dot(Dot {
                transform,
                radius: 1.0,
                color: [1.0; 4],
            })]);
            let clip = transform.clip_from_local(
                scene
                    .camera
                    .clip_from_world(viewport.x / viewport.y)
                    .unwrap(),
                viewport,
            );
            let inside = clip.project_point3(Vec3::new(0.8, 0.0, 0.0)).truncate();
            let corner = clip.project_point3(Vec3::new(0.8, 0.8, 0.0)).truncate();
            assert_eq!(scene.pick(inside, viewport, |_| true).unwrap().item, 0);
            assert!(scene.pick(corner, viewport, |_| true).is_none());
        }
    }

    #[test]
    fn picks_text_pane_bounds() {
        let viewport = Vec2::new(800.0, 600.0);
        for space in [Space::World, Space::Overlay, Space::Hud] {
            for background in [None, Some([0.0; 4]), Some([1.0; 4])] {
                let transform = Transform {
                    space,
                    offset: Vec2::ZERO,
                    translation: if space == Space::Hud {
                        Vec3::new(120.0, -126.0, 0.0)
                    } else {
                        Vec3::new(1.0, 0.4, 1.0)
                    },
                    rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_4),
                    scale: if space == Space::Hud {
                        Vec3::new(1.3, 0.8, 1.0)
                    } else {
                        Vec3::new(0.02, 0.01, 1.0)
                    },
                };
                let mut scene = scene(vec![Item::Text(Text {
                    transform,
                    spec: TextSpec {
                        content: "An event".into(),
                        font: FontId(0),
                        size: 20.0,
                        max_width: None,
                    },
                    color: [1.0; 4],
                    background,
                    label: None,
                    layout: Some(TextLayout {
                        glyphs: Vec::new().into(),
                        bounds: [100.0, 27.0],
                    }),
                })]);
                let clip = transform.clip_from_local(
                    scene
                        .camera
                        .clip_from_world(viewport.x / viewport.y)
                        .unwrap(),
                    viewport,
                );

                // Include pane padding while rejecting points beyond each edge.
                for (local, inside) in [
                    (Vec3::new(50.0, -13.5, 0.0), true),
                    (Vec3::new(-3.5, 3.5, 0.0), true),
                    (Vec3::new(103.5, -30.5, 0.0), true),
                    (Vec3::new(-4.5, -13.5, 0.0), false),
                    (Vec3::new(104.5, -13.5, 0.0), false),
                    (Vec3::new(50.0, 4.5, 0.0), false),
                    (Vec3::new(50.0, -31.5, 0.0), false),
                ] {
                    let point = clip.project_point3(local).truncate();
                    assert_eq!(
                        scene.pick(point, viewport, |_| true).is_some(),
                        inside && background.is_some()
                    );
                }

                let Item::Text(text) = &mut scene.items[0] else {
                    unreachable!()
                };
                text.layout = None;
                let point = clip.project_point3(Vec3::new(50.0, -13.5, 0.0)).truncate();
                assert!(scene.pick(point, viewport, |_| true).is_none());
            }
        }
    }

    #[test]
    fn misses_return_none() {
        let scenes = [
            scene(vec![]),
            scene(vec![plane(
                Vec3::new(0.0, 0.0, 9.0),
                Quat::IDENTITY,
                Vec3::ONE,
            )]),
            scene(vec![plane(
                Vec3::ZERO,
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                Vec3::ONE,
            )]),
        ];
        for scene in scenes {
            assert!(
                scene
                    .pick(Vec2::ZERO, Vec2::splat(1000.0), |_| true)
                    .is_none()
            );
        }
        let scene = scene(vec![plane(
            Vec3::new(0.0, 0.0, 2.0),
            Quat::IDENTITY,
            Vec3::ONE,
        )]);
        assert!(
            scene
                .pick(Vec2::splat(0.9), Vec2::splat(1000.0), |_| true)
                .is_none()
        );
    }

    #[test]
    fn hud_keeps_screen_coordinates() {
        let transform = Transform {
            space: Space::Hud,
            offset: Vec2::ZERO,
            translation: Vec3::new(24.0, -24.0, 0.0),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        };
        let mut scene = scene(vec![]);
        for viewport in [
            Vec2::new(800.0, 600.0),
            Vec2::new(1600.0, 900.0),
            Vec2::new(600.0, 800.0),
        ] {
            let aspect = viewport.x / viewport.y;
            let before =
                transform.clip_from_local(scene.camera.clip_from_world(aspect).unwrap(), viewport);
            scene.camera.orbit(Vec2::new(0.2, 0.1));
            scene.camera.pan(Vec2::new(0.1, -0.2));
            scene.camera.zoom(-250.0);
            scene.camera.focus(Vec3::new(3.0, 2.0, 1.0));
            let after =
                transform.clip_from_local(scene.camera.clip_from_world(aspect).unwrap(), viewport);
            assert_eq!(before, after);

            let point = after.project_point3(Vec3::new(12.0, -8.0, 0.0));
            let pixels = Vec2::new(
                (point.x + 1.0) * viewport.x * 0.5,
                (1.0 - point.y) * viewport.y * 0.5,
            );
            assert!(pixels.abs_diff_eq(Vec2::new(36.0, 32.0), TOLERANCE));
            assert_eq!(point.z, 0.0);
        }
    }

    #[test]
    fn picks_hud_before_world() {
        let mut hud = plane(Vec3::new(120.0, -126.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let Item::Plane(ref mut label) = hud else {
            unreachable!()
        };
        label.transform.space = Space::Hud;
        label.size = Vec2::new(200.0, 28.0);
        let mut scene = scene(vec![
            hud,
            plane(Vec3::ZERO, Quat::IDENTITY, Vec3::splat(100.0)),
        ]);
        let viewport = Vec2::new(800.0, 600.0);
        let inside = Vec2::new(
            120.0 / viewport.x * 2.0 - 1.0,
            1.0 - 126.0 / viewport.y * 2.0,
        );
        let outside = Vec2::new(230.0 / viewport.x * 2.0 - 1.0, inside.y);
        assert_eq!(scene.pick(inside, viewport, |_| false).unwrap().item, 0);
        assert_eq!(scene.pick(outside, viewport, |_| true).unwrap().item, 1);

        scene.camera.orbit(Vec2::new(0.2, 0.1));
        scene.camera.pan(Vec2::new(0.1, -0.2));
        scene.camera.zoom(-250.0);
        scene.camera.focus(Vec3::new(3.0, 2.0, 1.0));
        let hit = scene.pick(inside, viewport, |_| true).unwrap();
        assert_eq!(hit.item, 0);
        assert!(
            hit.point
                .abs_diff_eq(Vec3::new(120.0, -126.0, 0.0), TOLERANCE)
        );
        assert!(scene.pick(inside, Vec2::ZERO, |_| true).is_none());
        assert!(scene.pick(Vec2::NAN, viewport, |_| true).is_none());
    }

    const TOLERANCE: f32 = 0.0001;

    fn check_map_zoom(items: Vec<Item>, height: f32, slope: f32) {
        let mut scene = scene(items);
        for viewport in [Vec2::new(800.0, 600.0), Vec2::new(600.0, 900.0)] {
            for orbit in [Vec2::ZERO, Vec2::new(0.12, 0.1)] {
                for scroll in [-350.0, 350.0, -100_000.0, 100_000.0] {
                    scene.camera = Camera::new(CameraConfig {
                        position: Vec3::new(0.0, 6.0, 0.0),
                        focus: Vec3::ZERO,
                        vertical_fov: 45.0_f32.to_radians(),
                        near: 0.01,
                        far: 100.0,
                    });
                    scene.camera.orbit(orbit);
                    let cursor = Vec2::new(0.35, -0.25);
                    let aspect = viewport.x / viewport.y;
                    let ray = scene.camera.ray(cursor, aspect).unwrap();
                    let distance = (height + slope * ray.origin.x - ray.origin.y)
                        / (ray.direction.y - slope * ray.direction.x);
                    let anchor = ray.origin + ray.direction * distance;

                    // The same water or sloping-terrain point must stay beneath the cursor.
                    scene.zoom_at(cursor, viewport, scroll);
                    let projected = scene
                        .camera
                        .clip_from_world(aspect)
                        .unwrap()
                        .project_point3(anchor);
                    assert!(
                        projected.truncate().abs_diff_eq(cursor, TOLERANCE),
                        "cursor drift: height={height}, orbit={orbit:?}, scroll={scroll}, projected={projected:?}"
                    );
                }
            }
        }
    }

    fn scene(items: Vec<Item>) -> Scene {
        Scene::new(SceneConfig {
            camera: Camera::new(CameraConfig {
                position: Vec3::new(0.0, 0.0, 6.0),
                focus: Vec3::ZERO,
                vertical_fov: 90.0_f32.to_radians(),
                near: 0.1,
                far: 100.0,
            }),
            items,
        })
    }

    fn plane(position: Vec3, rotation: Quat, scale: Vec3) -> Item {
        Item::Plane(Plane {
            transform: Transform {
                space: Space::World,
                offset: Vec2::ZERO,
                translation: position,
                rotation,
                scale,
            },
            size: Vec2::splat(2.0),
            color: [1.0; 4],
        })
    }
}
