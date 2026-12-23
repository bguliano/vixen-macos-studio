// The 3D preview (studio_scene3d.rs). Surfaces are lit per pixel by the lights that reach their patch, each checked against
// the solids listed as possibly in its way, so light passes through an opening and stops at a wall. Light adds up in linear
// space; the result is tone mapped and written as sRGB values, since the target is plain Unorm like the 2D preview's.
// An approximation for looking right, not photometry.

struct Scene {
    view_proj: mat4x4<f32>,
    eye: vec4<f32>,      // w: world size of one pixel at distance 1
    right: vec4<f32>,    // w: tan of half the horizontal field of view
    up: vec4<f32>,       // w: tan of half the vertical field of view
    forward: vec4<f32>,  // w: 1 for a night sky
    ambient: f32,
    exposure: f32,
    pad: vec2<f32>,
};
struct Light {
    position: vec3<f32>,
    radius: f32,
    brightness: f32,
    reach: f32,
    softness: f32,
    halo: f32,
    aim: vec3<f32>,
    edge: f32,   // cosine of half its beam; under -1 shines all round
    width: f32,  // of what shines, for the edges of shadows
    pad0: f32,
    pad1: f32,
    pad2: f32,
};
struct LightColor {
    linear: vec4<f32>,
    encoded: vec4<f32>,  // exactly what the 2D preview shows, over black
};
struct Surface { first: u32, count: u32 };
struct Link { light: u32, first: u32, count: u32, soft: u32, open: u32 };
struct Share { light: u32, strength: f32 };
struct Occluder { x: vec4<f32>, y: vec4<f32>, z: vec4<f32>, shape: vec4<u32> };

@group(0) @binding(0) var<uniform> scene: Scene;
@group(0) @binding(1) var<storage, read> lights: array<Light>;
@group(0) @binding(2) var<storage, read> colors: array<LightColor>;
@group(0) @binding(3) var<storage, read> surfaces: array<Surface>;
@group(0) @binding(4) var<storage, read> links: array<Link>;
@group(0) @binding(5) var<storage, read> blockers: array<u32>;
@group(0) @binding(6) var<storage, read> occluders: array<Occluder>;
@group(0) @binding(7) var<storage, read> shares: array<Share>;

fn encode(c: vec3<f32>) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(1.055 * pow(v, vec3<f32>(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3<f32>(0.0031308));
}

// Half a step of noise, so a wall fading into the dark doesn't show bands.
fn dither(at: vec2<f32>) -> f32 {
    return (fract(52.9829189 * fract(dot(at, vec2<f32>(0.06711056, 0.00583715)))) - 0.5) / 255.0;
}

struct SurfaceOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) @interpolate(flat) surface: u32,
    @location(4) at: vec2<f32>,  // on its patch, 0 to 1
};

@vertex
fn surface_vs(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) color: vec3<f32>, @location(3) surface: u32, @location(4) at: vec2<f32>) -> SurfaceOut {
    var out: SurfaceOut;
    out.clip = scene.view_proj * vec4<f32>(position, 1.0);
    out.world = position;
    out.normal = normal;
    out.color = color;
    out.surface = surface;
    out.at = at;
    return out;
}

const MISSED: vec2<f32> = vec2<f32>(1.0, 0.0);

// Where along the segment from `a` to `b`, 0 to 1, it goes into and out of the solid grown by `grow` metres each way. In after
// out is a miss.
fn crossing(index: u32, a: vec3<f32>, b: vec3<f32>, grow: f32) -> vec2<f32> {
    let o = occluders[index];
    let a4 = vec4<f32>(a, 1.0);
    let b4 = vec4<f32>(b, 1.0);
    var p = vec3<f32>(dot(o.x, a4), dot(o.y, a4), dot(o.z, a4));
    var d = vec3<f32>(dot(o.x, b4), dot(o.y, b4), dot(o.z, b4)) - p;
    if (grow != 0.0) {
        // Growing a slope or a curve by its box moves it less than the box, so those grow by more.
        let by = grow * select(select(1.3, 3.0, o.shape.x == 3u), 1.0, o.shape.x == 0u);
        let size = 1.0 + by * vec3<f32>(length(o.x.xyz), length(o.y.xyz), length(o.z.xyz));
        if (min(size.x, min(size.y, size.z)) <= 0.0) { return MISSED; }
        p /= size;
        d /= size;
    }
    var near = 0.0;
    var far = 1.0;
    if (o.shape.x == 2u) {
        let qa = dot(d, d);
        let qb = dot(p, d);
        let disc = qb * qb - qa * (dot(p, p) - 1.0);
        if (disc <= 0.0 || qa < 1e-12) { return MISSED; }
        let root = sqrt(disc);
        return vec2<f32>(max(near, (-qb - root) / qa), min(far, (-qb + root) / qa));
    }
    let safe = select(d, vec3<f32>(1e-9), abs(d) < vec3<f32>(1e-9));
    let t0 = (-1.0 - p) / safe;
    let t1 = (1.0 - p) / safe;
    let lo = min(t0, t1);
    let hi = max(t0, t1);
    if (o.shape.x == 1u) {
        near = max(near, lo.y);
        far = min(far, hi.y);
        let qa = dot(d.xz, d.xz);
        let qb = dot(p.xz, d.xz);
        let qc = dot(p.xz, p.xz) - 1.0;
        if (qa < 1e-12) { return select(MISSED, vec2<f32>(near, far), qc < 0.0); }
        let disc = qb * qb - qa * qc;
        if (disc <= 0.0) { return MISSED; }
        let root = sqrt(disc);
        return vec2<f32>(max(near, (-qb - root) / qa), min(far, (-qb + root) / qa));
    }
    if (o.shape.x == 3u) {
        // A gable roof: a box's ends, its underside, and two slopes meeting at the ridge.
        near = max(near, lo.x);
        far = min(far, hi.x);
        var planes = array<vec2<f32>, 3>(vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 2.0), vec2<f32>(1.0, -2.0));
        for (var i = 0; i < 3; i++) {
            let start = dot(planes[i], p.yz) - 1.0;
            let along = dot(planes[i], d.yz);
            if (abs(along) < 1e-9) {
                if (start > 0.0) { return MISSED; }
            } else if (along > 0.0) {
                far = min(far, -start / along);
            } else {
                near = max(near, -start / along);
            }
        }
        return vec2<f32>(near, far);
    }
    return vec2<f32>(max(near, max(lo.x, max(lo.y, lo.z))), min(far, min(hi.x, min(hi.y, hi.z))));
}

fn hit(index: u32, t: vec2<f32>) -> bool {
    if (occluders[index].shape.x != 0u) { return t.y - t.x > 1e-4; }
    // Pieces of one wall meet edge to edge, so grazing the seam counts as a hit.
    return t.y - t.x > -1e-6 && t.y > 1e-5 && t.x < 0.99999;
}

// Whether a solid that's in the way hides all of a light `width` round `b` from `a`. It may say no when it does.
fn hides(index: u32, a: vec3<f32>, b: vec3<f32>, width: f32) -> bool {
    let o = occluders[index];
    if (o.shape.x == 0u) {
        // Through the middle of a wall or a table top, with everything else that goes to the light well inside its edges. Shrunk
        // by the light's width there'd be nothing left of one that's thinner than the light.
        let size = vec3<f32>(length(o.x.xyz), length(o.y.xyz), length(o.z.xyz));
        let a4 = vec4<f32>(a, 1.0);
        let p = vec3<f32>(dot(o.x, a4), dot(o.y, a4), dot(o.z, a4));
        let to = b - a;
        let d = vec3<f32>(dot(o.x.xyz, to), dot(o.y.xyz, to), dot(o.z.xyz, to));
        let thin = select(select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 1.0, 0.0), size.y >= size.z), vec3<f32>(1.0, 0.0, 0.0), size.x >= size.y && size.x >= size.z);
        let through = dot(d, thin);
        let square = abs(through) / dot(size, thin) - width;
        let t = -dot(p, thin) / select(through, 1e-9, abs(through) < 1e-9);
        if (square > 0.0 && t > 0.0 && t < 1.0) {
            let inside = abs(p + d * t) + width * t * length(to) / square * size;
            if (all(inside * (1.0 - thin) < vec3<f32>(1.0))) { return true; }
        }
    }
    return hit(index, crossing(index, a, b, -width));
}

const SHADOW_RAYS: u32 = 10u;
const EDGES: u32 = 8u;

// How much of a light can be seen from `p`, 0 to 1. Most places see all or nothing of it, which a ray or two past each solid
// settles; only at the edge of a shadow does it take more, and those only past the solids whose edge it is.
fn seen(link: Link, p: vec3<f32>, source: Light, at: vec2<f32>) -> f32 {
    var edges: array<u32, EDGES>;
    var count = 0u;
    let width = source.width * f32(link.soft);
    for (var j = link.first; j < link.first + link.count; j++) {
        let solid = blockers[j];
        let t = crossing(solid, p, source.position, width);
        if (!hit(solid, t)) { continue; }
        // The rays to the light are only as far apart as they've come, so near `p` its edge is sharper.
        if (width <= 0.0) { return 0.0; }
        if (!hit(solid, crossing(solid, p, source.position, width * min(t.y + 0.01, 1.0)))) { continue; }
        if (hides(solid, p, source.position, width)) { return 0.0; }
        if (count < EDGES) {
            edges[count] = solid;
            count++;
        } else if (hit(solid, crossing(solid, p, source.position, 0.0))) {
            return 0.0;
        }
    }
    if (count == 0u) { return 1.0; }
    let to = normalize(source.position - p);
    let side = normalize(cross(to, select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(to.y) > 0.9)));
    let up = cross(side, to);
    // Points spread evenly over its face, turned differently at each pixel so their steps don't show.
    let turn = fract(52.9829189 * fract(dot(at, vec2<f32>(0.06711056, 0.00583715)))) * 6.2831853;
    var clear = 0.0;
    for (var i = 0u; i < SHADOW_RAYS; i++) {
        let far = width * sqrt((f32(i) + 0.5) / f32(SHADOW_RAYS));
        let angle = f32(i) * 2.3999632 + turn;
        let end = source.position + (side * cos(angle) + up * sin(angle)) * far;
        var open = 1.0;
        for (var j = 0u; j < count; j++) {
            if (hit(edges[j], crossing(edges[j], p, end, 0.0))) { open = 0.0; break; }
        }
        clear += open;
    }
    return clear / f32(SHADOW_RAYS);
}

@fragment
fn surface_fs(in: SurfaceOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    // Off the surface, so it doesn't stand in its own light.
    let p = in.world + n * 0.003;
    var light = vec3<f32>(scene.ambient) * (0.85 + 0.15 * n.y);
    let run = surfaces[in.surface];
    for (var i = run.first; i < run.first + run.count; i++) {
        let link = links[i];
        let color = colors[link.light].linear.rgb;
        if (max(color.r, max(color.g, color.b)) <= 0.0) { continue; }
        let source = lights[link.light];
        let to = source.position - p;
        let d2 = dot(to, to);
        if (d2 >= source.reach * source.reach) { continue; }
        // A little wrap stands in for light bouncing round a room.
        let facing = (dot(n, to) / sqrt(max(d2, 1e-8)) + 0.12) / 1.12;
        if (facing <= 0.0) { continue; }
        var beam = 1.0;
        if (source.edge > -1.5) {
            let along = -dot(source.aim, to) / sqrt(max(d2, 1e-8));
            beam = smoothstep(source.edge, mix(source.edge, 1.0, 0.5), along);
            if (beam <= 0.0) { continue; }
        }
        // What room models leave of it, found at the patch's corners.
        var through = 1.0;
        if (link.open != 0xffffffffu) {
            let corners = unpack4x8unorm(link.open);
            through = mix(mix(corners.x, corners.y, in.at.x), mix(corners.w, corners.z, in.at.x), in.at.y);
            if (through <= 0.0) { continue; }
        }
        let open = through * seen(link, p, source, in.clip.xy);
        if (open <= 0.0) { continue; }
        let edge = d2 / (source.reach * source.reach);
        let fade = (1.0 - edge * edge) * (1.0 - edge * edge);
        light += color * (source.brightness * facing * fade * beam * open / (d2 + source.softness));
    }
    let shown = 1.0 - exp(-in.color * light * scene.exposure);
    return vec4<f32>(encode(shown) + dither(in.clip.xy), 1.0);
}

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) light: vec3<f32>,
    @location(1) color: vec3<f32>,
};

// A room model: how much of each light gets to each of its corners is worked out with the layout (studio_scene3d_mesh.rs).
@vertex
fn mesh_vs(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) color: vec3<f32>, @location(3) run: u32) -> MeshOut {
    var out: MeshOut;
    out.clip = scene.view_proj * vec4<f32>(position, 1.0);
    out.color = color;
    out.light = vec3<f32>(scene.ambient) * (0.85 + 0.15 * normal.y);
    let first = run & 0x07ffffffu;
    for (var i = first; i < first + (run >> 27u); i++) {
        out.light += colors[shares[i].light].linear.rgb * shares[i].strength;
    }
    return out;
}

@fragment
fn mesh_fs(in: MeshOut) -> @location(0) vec4<f32> {
    let shown = 1.0 - exp(-in.color * in.light * scene.exposure);
    return vec4<f32>(encode(shown) + dither(in.clip.xy), 1.0);
}

struct BulbOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) light: u32,
    @location(2) @interpolate(flat) halo: f32,
};

// The glow round a bulb, in bulb radii.
const GLOW: f32 = 6.0;

@vertex
fn bulb_vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) index: u32) -> BulbOut {
    let source = lights[index];
    var out: BulbOut;
    out.light = index;
    // The glow of a prop's lights is seen on what it lights, not itself.
    if (source.radius <= 0.0) {
        out.clip = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        return out;
    }
    let corner = vec2<f32>(f32(vertex & 1u), f32((vertex >> 1u) & 1u)) * 2.0 - 1.0;
    let toward = scene.eye.xyz - source.position;
    let distance = max(length(toward), 1e-4);
    // Never under a pixel or so, or a far-off bulb flickers out as the camera moves.
    let radius = max(source.radius, distance * scene.eye.w * 1.25);
    // In front of whatever holds it, and shrunk to look the same size there.
    let pull = min(radius * 1.5, distance * 0.5);
    let center = source.position + toward / distance * pull;
    // A dot has no halo: only itself, and room for its smooth edge.
    let extent = select(1.0 + distance * scene.eye.w * 1.5 / radius, GLOW, source.halo > 0.0);
    let size = radius * extent * (distance - pull) / distance;
    out.clip = scene.view_proj * vec4<f32>(center + (scene.right.xyz * corner.x + scene.up.xyz * corner.y) * size, 1.0);
    out.at = corner * extent;
    // A spotlight hardly glares at anyone behind it.
    out.halo = source.halo * select(1.0, mix(0.15, 1.0, smoothstep(-0.1, 0.6, dot(source.aim, toward) / distance)), source.edge > -1.5);
    return out;
}

@fragment
fn bulb_fs(in: BulbOut) -> @location(0) vec4<f32> {
    let r = length(in.at);
    let width = max(fwidth(r), 1e-4);
    let disc = clamp((1.0 - r) / width + 0.5, 0.0, 1.0);
    let halo = in.halo;
    // Dots write depth, so what's round one mustn't.
    if (halo <= 0.0 && disc <= 0.0) { discard; }
    let color = colors[in.light].encoded;
    // An unlit bulb is dim glass; a lit one is exactly its colour in the 2D preview.
    let glass = encode(vec3<f32>(0.004 + 0.3 * scene.ambient));
    let bulb = color.rgb + glass * (1.0 - color.a);
    let glow = pow(clamp(1.0 - r / GLOW, 0.0, 1.0), 3.0) * 0.45 * halo;
    return vec4<f32>(bulb * disc + color.rgb * glow * (1.0 - disc), disc);
}

struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn sky_vs(@builtin(vertex_index) vertex: u32) -> SkyOut {
    let corner = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u)) * 2.0 - 1.0;
    var out: SkyOut;
    out.clip = vec4<f32>(corner, 1.0, 1.0);
    out.ndc = corner;
    return out;
}

@fragment
fn sky_fs(in: SkyOut) -> @location(0) vec4<f32> {
    if (scene.forward.w < 0.5) { return vec4<f32>(0.035, 0.037, 0.042, 1.0); }
    let ray = normalize(scene.forward.xyz + scene.right.xyz * in.ndc.x * scene.right.w + scene.up.xyz * in.ndc.y * scene.up.w);
    let height = clamp(ray.y, 0.0, 1.0);
    let sky = mix(vec3<f32>(0.012, 0.017, 0.036), vec3<f32>(0.0025, 0.0035, 0.010), sqrt(height));
    return vec4<f32>(encode(sky * (0.6 + 4.0 * scene.ambient)) + dither(in.clip.xy), 1.0);
}
