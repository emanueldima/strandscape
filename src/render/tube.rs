use {
    super::{QUAD, WorldView},
    crate::scene::Tube,
    bytemuck::{Pod, Zeroable},
    glam::{Mat4, Vec2, Vec4},
    wgpu::util::DeviceExt,
};

pub(super) struct TubeRenderer {
    pipeline: wgpu::RenderPipeline,
    view: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    vertices: Option<wgpu::Buffer>,
    vertex_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Vertex {
    position: [f32; 2],
    start_radius: [f32; 4],
    end: [f32; 3],
    color: [f32; 4],
}

pub(super) fn build(tube: &Tube, clip_from_world: Mat4, viewport: Vec2) -> Option<[Vertex; 6]> {
    let mut ends = [tube.start, tube.end];
    let mut points = ends.map(|point| clip_from_world * point.extend(1.0));
    if points.iter().any(|point| !point.is_finite())
        || !viewport.is_finite()
        || viewport.min_element() <= 0.0
        || !tube.radius.is_finite()
        || tube.radius <= 0.0
        || tube.start == tube.end
    {
        return None;
    }

    // Clip the centerline before division; retain matching world points for surface depth.
    for plane in [Vec4::Z, Vec4::new(0.0, 0.0, -1.0, 1.0)] {
        let distances = points.map(|point| point.dot(plane));
        if distances.iter().all(|distance| *distance < 0.0) {
            return None;
        }
        for index in 0..2 {
            if distances[index] < 0.0 {
                let t = distances[index] / (distances[index] - distances[1 - index]);
                points[index] = points[index].lerp(points[1 - index], t);
                ends[index] = ends[index].lerp(ends[1 - index], t);
            }
        }
    }
    if points.iter().any(|point| point.w <= 0.0) || ends[0] == ends[1] {
        return None;
    }

    let [start, end] = points.map(|point| point.truncate().truncate() / point.w);
    let extent = Vec2::splat(tube.radius * 2.0) / viewport;
    let min = start.min(end) - extent;
    let max = start.max(end) + extent;

    // A pixel-expanded rectangle covers the shaded tube and its rounded ends.
    Some(QUAD.map(|[x, y]| Vertex {
        position: (min + (Vec2::new(x, y) + Vec2::splat(0.5)) * (max - min)).to_array(),
        start_radius: ends[0].extend(tube.radius).to_array(),
        end: ends[1].to_array(),
        color: tube.color,
    }))
}

impl TubeRenderer {
    pub(super) fn new(
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Tube"),
            source: wgpu::ShaderSource::Wgsl(include_str!("tube.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Tube"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4, 2 => Float32x3, 3 => Float32x4],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let view = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tube view"),
            size: std::mem::size_of::<WorldView>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Tube view"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            view,
            bind_group,
            vertices: None,
            vertex_count: 0,
        }
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[Vertex],
        view: &WorldView,
    ) {
        self.vertex_count = vertices.len() as u32;
        self.vertices = None;
        if vertices.is_empty() {
            return;
        }
        queue.write_buffer(&self.view, 0, bytemuck::bytes_of(view));
        self.vertices = Some(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Tube vertices"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
        );
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(vertices) = &self.vertices else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(0..self.vertex_count, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use {super::*, glam::Vec3};

    #[test]
    fn tubes_keep_pixel_width() {
        for (physical, scale) in [
            (Vec2::new(800.0, 600.0), 1.0),
            (Vec2::new(1600.0, 1200.0), 2.0),
            (Vec2::new(600.0, 900.0), 1.0),
        ] {
            let viewport = physical / scale;
            let projection = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
            for depths in [[2.0, 2.0], [5.0, 10.0], [20.0, 5.0]] {
                let tube = Tube {
                    lifts: [0.0; 2],
                    start: Vec3::new(-0.5, 0.0, -depths[0]),
                    end: Vec3::new(0.5, 0.0, -depths[1]),
                    radius: 1.0,
                    color: [1.0; 4],
                };
                let vertices = build(&tube, projection, viewport).unwrap();
                let min = Vec2::from_array(vertices[0].position);
                let max = Vec2::from_array(vertices[2].position);
                assert!(((max.y - min.y) * viewport.y * 0.5 - 2.0).abs() < 0.001);
            }
        }
    }

    #[test]
    fn quads_cover_projected_tubes() {
        let viewport = Vec2::new(800.0, 600.0);
        let projection = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
        for (start, end) in [
            (Vec3::new(-2.0, 0.0, -5.0), Vec3::new(2.0, 0.0, -5.0)),
            (Vec3::new(0.0, 0.0, -2.0), Vec3::new(0.0, 0.0, -5.0)),
            (Vec3::new(2.0, -1.0, -5.0), Vec3::new(3.0, 1.0, -3.0)),
            (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, -3.0)),
            (Vec3::new(0.0, 1.0, -3.0), Vec3::new(0.0, 0.0, 1.0)),
            (Vec3::new(0.0, 0.0, -200.0), Vec3::new(0.0, 1.0, -3.0)),
        ] {
            let tube = Tube {
                lifts: [0.0; 2],
                start,
                end,
                radius: 1.0,
                color: [1.0; 4],
            };
            let vertices = build(&tube, projection, viewport).unwrap();
            let min = Vec2::from_array(vertices[0].position);
            let max = Vec2::from_array(vertices[2].position);
            let start = Vec3::from_array(vertices[0].start_radius[..3].try_into().unwrap());
            let end = Vec3::from_array(vertices[0].end);
            for point in [start, end] {
                let clip = projection * point.extend(1.0);
                assert!(clip.is_finite() && clip.w > 0.0);
                assert!(clip.z / clip.w >= -0.00001 && clip.z / clip.w <= 1.00001);
            }

            // Sample the projected centerline and circular end coverage, including axial views.
            for step in 0..=16 {
                let center = projection
                    .project_point3(start.lerp(end, step as f32 / 16.0))
                    .truncate();
                for slice in 0..32 {
                    let angle = slice as f32 / 32.0 * std::f32::consts::TAU;
                    let point =
                        center + Vec2::new(angle.cos(), angle.sin()) * tube.radius * 2.0 / viewport;
                    assert!(point.cmpge(min - Vec2::splat(0.0001)).all());
                    assert!(point.cmple(max + Vec2::splat(0.0001)).all());
                }
            }
        }
    }

    #[test]
    fn tubes_reject_hidden_segments() {
        let viewport = Vec2::new(800.0, 600.0);
        let projection = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
        for (start, end, radius) in [
            (Vec3::Z, Vec3::Z * 2.0, 1.0),
            (Vec3::Z * -101.0, Vec3::Z * -200.0, 1.0),
            (Vec3::Z * -0.01, Vec3::Z * -0.05, 1.0),
            (Vec3::Z * -5.0, Vec3::Z * -5.0, 1.0),
            (Vec3::Z * -5.0, Vec3::Z * -10.0, 0.0),
            (Vec3::Z * -5.0, Vec3::Z * -10.0, f32::NAN),
            (Vec3::NAN, Vec3::Z * -10.0, 1.0),
        ] {
            let tube = Tube {
                lifts: [0.0; 2],
                start,
                end,
                radius,
                color: [1.0; 4],
            };
            assert!(build(&tube, projection, viewport).is_none());
        }
    }
}
