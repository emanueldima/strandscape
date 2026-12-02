use {
    super::{QUAD, WorldView},
    crate::scene::Sphere,
    bytemuck::{Pod, Zeroable},
    glam::{Mat4, Vec2},
    wgpu::util::DeviceExt,
};

pub(super) struct SphereRenderer {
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
    local: [f32; 2],
    center_radius: [f32; 4],
    color: [f32; 4],
}

pub(super) fn build(sphere: &Sphere, clip_from_world: Mat4, viewport: Vec2) -> Option<[Vertex; 6]> {
    let (center, radius) = sphere.project(clip_from_world, viewport)?;
    let anchor = center.truncate().truncate() / center.w;
    let extent = Vec2::splat(sphere.radius * 2.0) / viewport;

    // Expand a world anchor in pixels; the shader supplies spherical shading and depth.
    Some(QUAD.map(|[x, y]| {
        let local = Vec2::new(x, y) * 2.0;
        Vertex {
            position: (anchor + local * extent).to_array(),
            local: local.to_array(),
            center_radius: sphere.center.extend(radius).to_array(),
            color: sphere.color,
        }
    }))
}

impl SphereRenderer {
    pub(super) fn new(
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        depth: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Sphere"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sphere.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Sphere"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let view = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Sphere view"),
            size: std::mem::size_of::<WorldView>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Sphere view"),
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
                label: Some("Sphere vertices"),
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
    fn spheres_keep_pixel_size() {
        for (physical, scale) in [
            (Vec2::new(800.0, 600.0), 1.0),
            (Vec2::new(1600.0, 1200.0), 2.0),
            (Vec2::new(600.0, 900.0), 1.0),
        ] {
            let viewport = physical / scale;
            let projection = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
            for depth in [2.0, 5.0, 20.0] {
                for radius in [4.0, 6.0] {
                    let sphere = Sphere {
                        lift: 0.0,
                        center: Vec3::new(0.2, -0.1, -depth),
                        radius,
                        color: [1.0; 4],
                    };
                    let vertices = build(&sphere, projection, viewport).unwrap();
                    let min = Vec2::from_array(vertices[0].position);
                    let max = Vec2::from_array(vertices[2].position);
                    let size = (max - min) * viewport * 0.5;
                    assert!(size.abs_diff_eq(Vec2::splat(radius * 2.0), 0.001));
                }
            }
        }
    }

    #[test]
    fn spheres_clip_invalid_anchors() {
        let viewport = Vec2::new(800.0, 600.0);
        let projection = Mat4::perspective_rh(0.8, viewport.x / viewport.y, 0.1, 100.0);
        for (z, radius, visible) in [
            (-5.0, 4.0, true),
            (-0.11, 4.0, true),
            (-0.05, 4.0, false),
            (0.0, 4.0, false),
            (1.0, 4.0, false),
            (-101.0, 4.0, false),
            (f32::NAN, 4.0, false),
            (-5.0, 0.0, false),
            (-5.0, f32::NAN, false),
        ] {
            let sphere = Sphere {
                lift: 0.0,
                center: Vec3::Z * z,
                radius,
                color: [1.0; 4],
            };
            assert_eq!(build(&sphere, projection, viewport).is_some(), visible);
        }
    }
}
