//! Room models: the triangles of scanned rooms, each in a compact file of its own in `Studio 3D Models` beside the scenes file.
//! A file is named by what's in it, and never changed, so scenes, copies and undone steps can share it. A `model` item only names it.
//! One that's missing or damaged is a problem of that item, and nothing else.
use crate::app::AppCore;
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use vixen_render::scene3d::Mesh;

pub const FOLDER: &str = "Studio 3D Models";
const MAGIC: &[u8; 4] = b"VSM1";
const ENTRY: &str = "model";
/// More than an import ever writes. Past it a file is damaged, or not ours.
const MOST: usize = 4_000_000;
/// Models kept ready with no view showing them.
const KEPT: usize = 4;

/// Models read lately.
pub type Cache = Vec<Arc<Mesh>>;

/// Whether a scene may name this file: nothing that could lead anywhere else.
pub fn is_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn path(core: &AppCore, name: &str) -> PathBuf {
    core.paths.root().join(FOLDER).join(format!("{name}.model"))
}

/// Two 64-bit FNV-1a sums, the second of the bytes and their order the other way about.
fn name_of(bytes: &[u8]) -> String {
    let sum = |start: u64, bytes: &mut dyn Iterator<Item = &u8>| bytes.fold(start, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{:016x}{:016x}", sum(0xcbf2_9ce4_8422_2325, &mut bytes.iter()), sum(0x8422_2325_cbf2_9ce4, &mut bytes.iter().rev()))
}

/// Points to a 65,535th of its size, paint in bytes, and triangles as steps from one corner to the next.
fn encode(mesh: &Mesh) -> Vec<u8> {
    let size = mesh.size();
    let low = mesh.points().iter().fold([f32::MAX; 3], |l, p| std::array::from_fn(|i| l[i].min(p[i])));
    let mut out = MAGIC.to_vec();
    out.extend((mesh.points().len() as u32).to_le_bytes());
    out.extend((mesh.triangles().len() as u32).to_le_bytes());
    low.iter().chain(&size).for_each(|v| out.extend(v.to_le_bytes()));
    for p in mesh.points() {
        for a in 0..3 {
            let at = if size[a] > 0.0 { ((p[a] - low[a]) / size[a] * 65535.0).round().clamp(0.0, 65535.0) } else { 0.0 };
            out.extend((at as u16).to_le_bytes());
        }
    }
    mesh.colors().iter().for_each(|c| out.extend(c));
    let mut last = 0i64;
    for i in mesh.triangles().iter().flatten() {
        let step = i64::from(*i) - last;
        last = i64::from(*i);
        let mut left = ((step << 1) ^ (step >> 63)) as u64;
        while left > 127 {
            out.push(left as u8 | 128);
            left >>= 7;
        }
        out.push(left as u8);
    }
    out
}

fn decode(name: &str, bytes: &[u8]) -> Option<Mesh> {
    let mut rest = bytes.strip_prefix(MAGIC)?;
    let mut take = |n: usize| -> Option<&[u8]> {
        let (head, tail) = rest.split_at_checked(n)?;
        rest = tail;
        Some(head)
    };
    let mut four = || take(4).map(|b| [b[0], b[1], b[2], b[3]]);
    let (points, triangles) = (u32::from_le_bytes(four()?) as usize, u32::from_le_bytes(four()?) as usize);
    if points > MOST || triangles > MOST {
        return None;
    }
    let mut box_ = [0.0f32; 6];
    for v in &mut box_ {
        *v = f32::from_le_bytes(four()?);
    }
    let at = take(points * 6)?.chunks_exact(6).map(|p| std::array::from_fn(|a| box_[a] + f32::from(u16::from_le_bytes([p[a * 2], p[a * 2 + 1]])) / 65535.0 * box_[a + 3])).collect();
    let colors = take(points * 3)?.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let mut corners = Vec::with_capacity(triangles * 3);
    let (mut last, mut left, mut shift) = (0i64, 0u64, 0);
    for b in rest {
        left |= u64::from(b & 127).checked_shl(shift)?;
        shift += 7;
        if b & 128 == 0 {
            last = last.checked_add((left >> 1) as i64 ^ -((left & 1) as i64))?;
            corners.push(u32::try_from(last).ok()?);
            (left, shift) = (0, 0);
        } else if shift > 56 {
            return None;
        }
    }
    if corners.len() != triangles * 3 || shift != 0 {
        return None;
    }
    Mesh::new(name.into(), at, colors, corners.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
}

/// Writes a model unless it's there already, and gives it back as it will be read, under its name.
pub fn save(core: &AppCore, mesh: &Mesh) -> Result<Arc<Mesh>, String> {
    let bytes = encode(mesh);
    let name = name_of(&bytes);
    let saved = decode(&name, &bytes).ok_or("The model couldn't be saved")?;
    let path = path(core, &name);
    if read(&path, &name).is_none() {
        let mut file = zip::ZipWriter::new(Cursor::new(Vec::new()));
        file.start_file(ENTRY, zip::write::SimpleFileOptions::default()).and_then(|()| file.write_all(&bytes).map_err(Into::into)).map_err(|e| e.to_string())?;
        let packed = file.finish().map_err(|e| e.to_string())?.into_inner();
        let fail = |e: String| format!("Couldn't save the room model: {e}");
        std::fs::create_dir_all(core.paths.root().join(FOLDER)).map_err(|e| fail(e.to_string()))?;
        vixen_io::file::write_atomic(&path, &packed).map_err(|e| fail(e.to_string()))?;
    }
    Ok(Arc::new(saved))
}

fn read(path: &std::path::Path, name: &str) -> Option<Mesh> {
    let file = std::fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let mut bytes = Vec::new();
    // The archive's own sum finds damage; the limit, one made to fill the memory.
    archive.by_name(ENTRY).ok()?.take(MOST as u64 * 24).read_to_end(&mut bytes).ok()?;
    decode(name, &bytes)
}

/// The model a scene names, or why it can't be shown.
pub fn load(core: &AppCore, name: &str) -> Result<Arc<Mesh>, String> {
    let mut cache = core.studio_display.scene3d.models.lock();
    if let Some(at) = cache.iter().position(|m| m.name() == name) {
        let mesh = cache.remove(at);
        cache.push(mesh.clone());
        return Ok(mesh);
    }
    let path = path(core, name);
    let mesh = read(&path, name).map(Arc::new).ok_or_else(|| {
        let what = if path.exists() { "damaged" } else { "missing" };
        format!("The file of this room model is {what}, so it isn't shown. Import the scan again, or delete it.")
    })?;
    cache.push(mesh.clone());
    if cache.len() > KEPT {
        cache.remove(0);
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_comes_back_as_it_was_and_a_damaged_one_does_not() {
        let points: Vec<[f32; 3]> = (0..400).map(|i| [(i % 20) as f32 * 0.21, (i as f32 * 0.7).sin(), (i / 20) as f32 * 0.33]).collect();
        let colors: Vec<[u8; 3]> = (0..400).map(|i| [i as u8, 255 - i as u8, 7]).collect();
        let triangles: Vec<[u32; 3]> = (0..379).filter(|i| i % 20 < 19).flat_map(|i| [[i, i + 20, i + 1], [i + 1, i + 20, i + 21]]).filter(|t| t[2] < 400).collect();
        let mesh = Mesh::new("m".into(), points.clone(), colors.clone(), triangles.clone()).unwrap();
        let bytes = encode(&mesh);
        let back = decode("x", &bytes).unwrap();
        assert_eq!((back.colors(), back.triangles()), (&colors[..], &triangles[..]));
        assert!(back.points().iter().zip(&points).all(|(a, b)| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3)));
        assert!(bytes.len() < 400 * 9 + triangles.len() * 5 + 40, "{}", bytes.len());
        // Cut short anywhere, or with something else in it, it's refused and nothing worse.
        assert!((0..bytes.len()).all(|n| decode("x", &bytes[..n]).is_none()));
        for at in 0..bytes.len() {
            let mut bad = bytes.clone();
            bad[at] ^= 0xff;
            let _ = decode("x", &bad);
        }
        assert!(is_name(&name_of(&bytes)) && !is_name("../../../../../../../../etc/passwd") && !is_name(""));
    }
}
