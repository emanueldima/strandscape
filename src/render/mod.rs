mod gpu;
mod labels;
mod sphere;
mod text;
mod tube;

use {
    crate::{
        scene::{Anchor, Dot, Item, Mesh, Scene, Space, Text, Tube},
        text::{FontError, FontSystem, GlyphImage, GlyphKey, TextLayout},
    },
    bytemuck::{Pod, Zeroable},
    glam::{Mat4, Vec2, Vec3, Vec4Swizzles},
    labels::LabelBox,
    std::{cmp::Ordering, collections::HashMap, rc::Rc},
    thiserror::Error,
};

pub(crate) use gpu::Target;

pub(crate) struct Renderer {
    fonts: FontSystem,
    gpu: gpu::Gpu,
    viewport: Viewport,
}

pub(crate) struct RenderConfig {
    pub(crate) viewport: Viewport,
    pub(crate) clear_color: [f64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewport {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) scale_factor: f64,
}

#[derive(Debug, Error)]
pub(crate) enum RenderError {
    #[error(transparent)]
    Font(#[from] FontError),
    #[error("GPU initialization failed: {0}")]
    Initialization(String),
    #[error("GPU surface failed: {0}")]
    Surface(String),
    #[error("The glyph atlas is full")]
    AtlasFull,
    #[error("Invalid camera or viewport")]
    InvalidView,
}

impl Renderer {
    pub(crate) async fn new(
        target: Target,
        fonts: FontSystem,
        config: RenderConfig,
    ) -> Result<Self, RenderError> {
        if !config.viewport.scale_factor.is_finite() || config.viewport.scale_factor <= 0.0 {
            return Err(RenderError::InvalidView);
        }

        let viewport = config.viewport;
        let gpu = gpu::Gpu::new(target, config).await?;
        Ok(Self {
            fonts,
            gpu,
            viewport,
        })
    }

    // Return the number of triangles submitted, excluding text glyphs.
    pub(crate) fn draw(&mut self, scene: &mut Scene) -> Result<usize, RenderError> {
        if self.viewport.width == 0 || self.viewport.height == 0 {
            return Ok(0);
        }

        let clip_from_world = scene
            .camera
            .clip_from_world(self.viewport.width as f32 / self.viewport.height as f32)
            .ok_or(RenderError::InvalidView)?;
        let viewport = Vec2::new(self.viewport.width as f32, self.viewport.height as f32)
            / self.viewport.scale_factor as f32;
        let mut list = DrawList {
            mesh_offsets: Vec::new(),
            planes: std::array::from_fn(|_| Vec::new()),
            spheres: Vec::new(),
            tubes: Vec::new(),
            world_view: WorldView {
                clip_from_world: clip_from_world.to_cols_array_2d(),
                viewport: [viewport.x, viewport.y, 0.0, 0.0],
            },
            text: TextBatch {
                runs: Vec::new(),
                images: HashMap::new(),
            },
        };

        self.place_labels(scene, clip_from_world, viewport)?;
        let lift_scale = scene.camera.lift_scale();
        let mut tubes = Vec::new();
        let mut triangles = 0;

        // Flatten domain objects into drawing data; only the backend sees wgpu.
        for item in &mut scene.items {
            match item {
                Item::Mesh(mesh) => {
                    // Skip map tiles outside the view.
                    if !mesh.visible(clip_from_world) {
                        continue;
                    }
                    triangles += mesh.triangles.len();
                    list.mesh_offsets.push((
                        list.planes[Layer::World as usize].len() as u32,
                        self.gpu.prepare_mesh(mesh),
                    ));
                }
                Item::Plane(plane) => {
                    // Invisible hit areas must not draw or occlude scene geometry.
                    if plane.color[3] == 0.0 {
                        continue;
                    }
                    let clip_from_local =
                        plane.transform.clip_from_local(clip_from_world, viewport);
                    for [x, y] in QUAD {
                        list.planes[Layer::from(plane.transform.space) as usize].push(
                            PlaneVertex {
                                position: (clip_from_local
                                    * Vec3::new(x * plane.size.x, y * plane.size.y, 0.0)
                                        .extend(1.0))
                                .to_array(),
                                color: plane.color,
                                circle: [0.0; 2],
                            },
                        );
                    }
                }
                Item::Dot(dot) => {
                    let clip_from_local = dot.transform.clip_from_local(clip_from_world, viewport);
                    list.planes[Layer::from(dot.transform.space) as usize]
                        .extend(dot_vertices(dot, clip_from_local));
                }
                Item::Sphere(sphere) => {
                    if let Some(vertices) =
                        sphere::build(&sphere.lifted(lift_scale), clip_from_world, viewport)
                    {
                        list.spheres.extend(vertices);
                    }
                }
                Item::Tube(tube) => {
                    tubes.push(tube.lifted(lift_scale));
                }
                Item::Text(text) => {
                    if text.label.is_none() {
                        // Cache the rendered layout so picking uses the same pane bounds.
                        text.layout = Some(self.fonts.layout(&text.spec)?);
                    }
                    let Some(layout) = text.layout.clone() else {
                        continue;
                    };
                    if layout.bounds[0] == 0.0 || layout.bounds[1] == 0.0 {
                        continue;
                    }
                    if let Some(dot) = text.label.and_then(|label| label.dot) {
                        let clip_from_local =
                            dot.transform.clip_from_local(clip_from_world, viewport);
                        list.planes[Layer::from(dot.transform.space) as usize]
                            .extend(dot_vertices(&dot, clip_from_local));
                    }
                    for glyph in layout.glyphs.iter() {
                        if let std::collections::hash_map::Entry::Vacant(entry) =
                            list.text.images.entry(glyph.key)
                        {
                            entry.insert(self.fonts.rasterize(glyph.key)?);
                        }
                    }
                    list.text.runs.push(TextDraw {
                        clip_from_local: text_matrix(text, &layout, clip_from_world, viewport),
                        layout,
                        color: text.color,
                        background: text.background,
                        layer: text.transform.space.into(),
                    });
                }
            }
        }

        sort_tubes(&mut tubes, clip_from_world);
        for tube in &tubes {
            if let Some(vertices) = tube::build(tube, clip_from_world, viewport) {
                list.tubes.extend(vertices);
            }
        }
        sort_text(&mut list.text.runs);
        self.gpu.draw(&list)?;

        // Planes, spheres, and tubes are unindexed triangle lists.
        let vertices =
            list.planes.iter().map(Vec::len).sum::<usize>() + list.spheres.len() + list.tubes.len();
        Ok(triangles + vertices / 3)
    }

    // Lay out the map labels that fit on screen without overlapping; hide the others.
    fn place_labels(
        &mut self,
        scene: &mut Scene,
        clip_from_world: Mat4,
        viewport: Vec2,
    ) -> Result<(), RenderError> {
        for item in &mut scene.items {
            let Item::Text(text) = item else { continue };
            if text.label.is_none() {
                continue;
            }
            // Shaping is slow the first time, so skip labels away from the screen.
            let anchor = text
                .transform
                .clip_from_local(clip_from_world, viewport)
                .w_axis;
            let near =
                anchor.z == 0.0 && (anchor.xy() / anchor.w).abs().max_element() < LABEL_REACH;
            text.layout = if near {
                Some(self.fonts.layout(&text.spec)?)
            } else {
                None
            };
        }

        let mut items = Vec::new();
        let mut boxes = Vec::new();
        for (index, item) in scene.items.iter().enumerate() {
            let Item::Text(text) = item else { continue };
            let (Some(label), Some(layout)) = (text.label, &text.layout) else {
                continue;
            };
            let matrix = text_matrix(text, layout, clip_from_world, viewport);
            let [width, height] = layout.bounds;
            let corners = [[0.0, 0.0], [width, 0.0], [0.0, -height], [width, -height]]
                .map(|[x, y]| matrix * Vec3::new(x, y, 0.0).extend(1.0))
                .map(|corner| corner.xy() / corner.w * viewport * 0.5);
            items.push(index);
            boxes.push(LabelBox {
                name: &text.spec.content,
                rank: label.rank,
                min: corners.into_iter().fold(Vec2::INFINITY, Vec2::min),
                max: corners.into_iter().fold(Vec2::NEG_INFINITY, Vec2::max),
            });
        }
        let shown = labels::select(&boxes);
        for (position, index) in items.into_iter().enumerate() {
            if let Item::Text(text) = &mut scene.items[index]
                && !shown.contains(&position)
            {
                text.layout = None;
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_meshes(&mut self, meshes: &[Rc<Mesh>]) {
        for mesh in meshes {
            self.gpu.prepare_mesh(mesh);
        }
    }

    pub(crate) fn retain_meshes(&mut self) {
        self.gpu.retain_meshes();
    }

    pub(crate) fn clear_meshes(&mut self) {
        self.gpu.clear_meshes();
    }

    pub(crate) fn resize(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        self.gpu.resize(viewport);
    }

    pub(crate) fn set_background(&mut self, color: [f64; 4]) {
        self.gpu.set_background(color);
    }
}

struct DrawList {
    mesh_offsets: Vec<(u32, usize)>,
    planes: [Vec<PlaneVertex>; 3],
    spheres: Vec<sphere::Vertex>,
    tubes: Vec<tube::Vertex>,
    world_view: WorldView,
    text: TextBatch,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    World,
    Overlay,
    Hud,
}

impl From<Space> for Layer {
    fn from(space: Space) -> Self {
        match space {
            Space::World => Self::World,
            Space::Overlay => Self::Overlay,
            Space::Hud => Self::Hud,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct WorldView {
    clip_from_world: [[f32; 4]; 4],
    viewport: [f32; 4],
}

struct TextBatch {
    runs: Vec<TextDraw>,
    images: HashMap<GlyphKey, GlyphImage>,
}

struct TextDraw {
    layout: TextLayout,
    clip_from_local: Mat4,
    color: [f32; 4],
    background: Option<[f32; 4]>,
    layer: Layer,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PlaneVertex {
    position: [f32; 4],
    color: [f32; 4],
    circle: [f32; 2],
}

const QUAD: [[f32; 2]; 6] = [
    [-0.5, -0.5],
    [0.5, -0.5],
    [0.5, 0.5],
    [-0.5, -0.5],
    [0.5, 0.5],
    [-0.5, 0.5],
];

// Distance from the screen's center at which labels cannot reach it; the edge is at 1.
const LABEL_REACH: f32 = 1.5;

// Place text on screen, with its label's anchor on its point.
fn text_matrix(text: &Text, layout: &TextLayout, clip_from_world: Mat4, viewport: Vec2) -> Mat4 {
    let matrix = text.transform.clip_from_local(clip_from_world, viewport);
    let [width, height] = layout.bounds;
    let shift = match text.label.map(|label| label.anchor) {
        None | Some(Anchor::TopLeft) => return matrix,
        Some(Anchor::Left) => Vec3::new(0.0, height, 0.0),
        Some(Anchor::Center) => Vec3::new(-width, height, 0.0),
    };
    matrix * Mat4::from_translation(shift * 0.5)
}

fn sort_tubes(tubes: &mut [Tube], clip_from_world: Mat4) {
    // Blend far tubes first, using view depth rather than distance from the eye.
    let depth = |tube: &Tube| (clip_from_world * ((tube.start + tube.end) * 0.5).extend(1.0)).w;
    tubes.sort_by(|a, b| depth(b).total_cmp(&depth(a)));
}

fn sort_text(runs: &mut [TextDraw]) {
    // Blend distant labels first within each layer; HUD stays above world overlays.
    runs.sort_by(|a, b| {
        a.layer.cmp(&b.layer).then_with(|| {
            if a.layer == Layer::Hud {
                return Ordering::Equal;
            }
            let a_depth = (a.clip_from_local * Vec3::ZERO.extend(1.0)).w;
            let b_depth = (b.clip_from_local * Vec3::ZERO.extend(1.0)).w;
            b_depth.total_cmp(&a_depth)
        })
    });
}

fn dot_vertices(dot: &Dot, clip_from_local: Mat4) -> [PlaneVertex; 6] {
    // A covering quad replaces the fan; the shader removes its corners.
    QUAD.map(|[x, y]| PlaneVertex {
        position: (clip_from_local
            * Vec3::new(x * dot.radius * 2.0, y * dot.radius * 2.0, 0.0).extend(1.0))
        .to_array(),
        color: dot.color,
        circle: [x * 2.0, y * 2.0],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_use_covering_quads() {
        let dot = Dot {
            transform: crate::scene::Transform {
                space: Space::Overlay,
                offset: Vec2::ZERO,
                translation: Vec3::new(2.0, 3.0, 4.0),
                rotation: glam::Quat::from_rotation_x(0.7),
                scale: Vec3::ONE,
            },
            radius: 0.08,
            color: [0.2, 0.3, 0.4, 0.5],
        };
        for space in [Space::World, Space::Overlay, Space::Hud] {
            let transform = crate::scene::Transform {
                space,
                ..dot.transform
            };
            let clip = transform.clip_from_local(
                Mat4::perspective_rh(0.8, 1.5, 0.1, 100.0),
                Vec2::new(1280.0, 850.0),
            );
            let vertices = dot_vertices(&dot, clip);
            assert_eq!(vertices.len(), 6);
            for (vertex, [x, y]) in vertices.iter().zip(QUAD) {
                let expected =
                    clip * Vec3::new(x * dot.radius * 2.0, y * dot.radius * 2.0, 0.0).extend(1.0);
                assert!(glam::Vec4::from_array(vertex.position).abs_diff_eq(expected, 0.00001));
                assert_eq!(vertex.circle, [x * 2.0, y * 2.0]);
                assert_eq!(vertex.color, dot.color);
            }
        }
    }

    #[test]
    fn tube_order_follows_camera() {
        let tubes = [Vec3::X * -2.0, Vec3::new(1.0, 0.0, 1.0), Vec3::Z * -2.0].map(|center| Tube {
            lifts: [0.0; 2],
            start: center - Vec3::Y,
            end: center + Vec3::Y,
            radius: 0.1,
            color: [1.0; 4],
        });
        for (eye, order) in [(Vec3::Z * 6.0, [2, 0, 1]), (Vec3::X * 6.0, [0, 2, 1])] {
            let clip = Mat4::perspective_rh(45.0_f32.to_radians(), 1.0, 0.1, 100.0)
                * Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
            let mut sorted = tubes;
            sort_tubes(&mut sorted, clip);
            for (tube, index) in sorted.into_iter().zip(order) {
                assert_eq!(tube.start, tubes[index].start);
            }
        }
    }

    #[test]
    fn orders_world_overlay_hud() {
        let mut runs: Vec<_> = [
            (Layer::Hud, 0.0),
            (Layer::World, 0.2),
            (Layer::World, 0.9),
            (Layer::Hud, 0.0),
            (Layer::World, 0.5),
            (Layer::Overlay, 0.4),
            (Layer::Overlay, 0.8),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (space, depth))| TextDraw {
            layout: TextLayout {
                bounds: [100.0, 27.0],
                glyphs: Vec::new().into(),
            },
            clip_from_local: Mat4 {
                w_axis: Vec3::ZERO.extend(depth),
                ..Mat4::IDENTITY
            },
            color: [index as f32, 0.0, 0.0, 1.0],
            background: None,
            layer: space,
        })
        .collect();
        sort_text(&mut runs);
        let order: Vec<_> = runs.iter().map(|run| run.color[0] as usize).collect();
        assert_eq!(order, [2, 4, 1, 6, 5, 0, 3]);
    }

    #[test]
    fn validates_shaders() {
        for source in [
            include_str!("plane.wgsl"),
            include_str!("text.wgsl"),
            include_str!("sphere.wgsl"),
            include_str!("tube.wgsl"),
        ] {
            let module = naga::front::wgsl::parse_str(source).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap();
        }
    }
}
