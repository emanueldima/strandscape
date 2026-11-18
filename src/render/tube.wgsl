struct View {
    clip_from_world: mat4x4<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) pixel: vec2<f32>,
    @location(1) @interpolate(flat) start_radius: vec4<f32>,
    @location(2) @interpolate(flat) end: vec3<f32>,
    @location(3) @interpolate(flat) color: vec4<f32>,
}

struct FragmentOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

const AXIAL_EPSILON: f32 = 1e-8;

@vertex
fn vs_main(@location(0) position: vec2<f32>, @location(1) start_radius: vec4<f32>,
    @location(2) end: vec3<f32>, @location(3) color: vec4<f32>) -> VertexOutput {
    return VertexOutput(vec4<f32>(position, 0.0, 1.0), position * view.viewport.xy * 0.5,
        start_radius, end, color);
}

@fragment
fn fs_main(input: VertexOutput) -> FragmentOutput {
    let start = view.clip_from_world * vec4<f32>(input.start_radius.xyz, 1.0);
    let end = view.clip_from_world * vec4<f32>(input.end, 1.0);
    let a = start.xy / start.w * view.viewport.xy * 0.5;
    let b = end.xy / end.w * view.viewport.xy * 0.5;
    let segment = b - a;
    let span_squared = dot(segment, segment);
    var t = select(1.0, 0.0, start.w <= end.w);
    if span_squared > AXIAL_EPSILON {
        t = clamp(dot(input.pixel - a, segment) / span_squared, 0.0, 1.0);
    }
    let local = (input.pixel - mix(a, b, t)) / input.start_radius.w;
    let height_squared = 1.0 - dot(local, local);
    if height_squared < 0.0 { discard; }

    // Undo perspective interpolation so depth follows the actual world centerline.
    let world_t = t * start.w / mix(end.w, start.w, t);
    let center = mix(input.start_radius.xyz, input.end, world_t);
    let projected_center = view.clip_from_world * vec4<f32>(center, 1.0);
    let horizontal = vec3<f32>(view.clip_from_world[0].x,
        view.clip_from_world[1].x, view.clip_from_world[2].x);
    let vertical = vec3<f32>(view.clip_from_world[0].y,
        view.clip_from_world[1].y, view.clip_from_world[2].y);
    let right = normalize(horizontal);
    let up = normalize(vertical);
    let front = cross(right, up);
    let axis = normalize(input.end - input.start_radius.xyz);
    var facing = front - axis * dot(front, axis);
    if dot(facing, facing) <= AXIAL_EPSILON {
        facing = front;
    }

    // Cylindrical lighting and rounded ends share constant-pixel radial coordinates.
    let normal = normalize(right * local.x + up * local.y
        + normalize(facing) * sqrt(height_squared));
    let radius = input.start_radius.w * 2.0 * projected_center.w
        / (view.viewport.y * length(vertical));
    let point = center + normal * radius;
    let projected = view.clip_from_world * vec4<f32>(point, 1.0);
    let depth = projected.z / projected.w;
    if depth < 0.0 || depth > 1.0 { discard; }
    let light = normalize(vec3<f32>(-0.5, 1.0, 0.7));
    let brightness = 0.25 + 0.75 * max(dot(normal, light), 0.0);
    return FragmentOutput(vec4<f32>(input.color.rgb * brightness, input.color.a), depth);
}
