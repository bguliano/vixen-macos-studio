//! Reads a USDZ (or plain USD) file's triangles with Apple's Model I/O. Only an import does, once: what a scene shows afterwards is
//! Studio's own. The framework is loaded at the first import, so starting the app and opening a show never touch it.
use super::import::{Paint, Part, Picture, Reading};
use std::path::Path;

/// The largest file taken, in bytes: a very detailed scan is a few hundred megabytes.
const LARGEST: u64 = 2_000_000_000;
/// The most triangles read. Far more than any phone's scan has.
const MOST: usize = 20_000_000;
/// Pictures are halved until they're no wider than this, still far finer than the paint made of them.
const WIDEST: usize = 2048;

pub fn read(path: &Path) -> Result<Reading, String> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let kind = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !["usdz", "usd", "usda", "usdc"].contains(&kind.as_str()) {
        return Err(format!("{name} isn't a USDZ file. In the scanning app, export the room as USDZ."));
    }
    let about = std::fs::metadata(path).map_err(|e| format!("Couldn't open {name}: {e}"))?;
    if !about.is_file() || about.len() > LARGEST {
        return Err(format!("{name} can't be imported: {}", if about.is_file() { "it's larger than 2 GB" } else { "it isn't a file" }));
    }
    model_io(path).map_err(|why| format!("Couldn't import {name}: {why}"))
}

#[cfg(not(target_arch = "aarch64"))]
fn model_io(_: &Path) -> Result<Reading, String> {
    Err("room models can only be read on a Mac with Apple silicon".into())
}

#[cfg(target_arch = "aarch64")]
use apple::model_io;

#[cfg(target_arch = "aarch64")]
mod apple {
    use super::*;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSString, NSURL};
    use std::arch::aarch64::{float32x4_t, int32x2_t};
    use std::collections::HashMap;
    use std::ffi::c_void;

    // From MDLMesh.h, MDLSubmesh.h, MDLMaterial.h, MDLTypes.h and MDLTexture.h.
    const FLOAT2: usize = 0xC0002;
    const FLOAT3: usize = 0xC0003;
    const INDEX_32: usize = 32;
    const TRIANGLES: isize = 2;
    const BASE_COLOR: usize = 0;
    const PROPERTY_TEXTURE: usize = 3;
    const PROPERTY_COLOR: usize = 4;
    const PROPERTY_FLOAT3: usize = 7;
    const PROPERTY_FLOAT4: usize = 8;
    const ENCODING_8: isize = 1;
    const ENCODING_16: isize = 2;

    type Matrix = [[f32; 4]; 4];
    const STILL: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorGetComponents(color: *const c_void) -> *const f64;
        fn CGColorGetNumberOfComponents(color: *const c_void) -> usize;
    }

    /// Sends a message whose answer is a vector, which comes back in a vector register.
    ///
    /// # Safety
    /// `to` answers `what`, which takes nothing and returns `R`, one vector.
    unsafe fn vector<R>(to: &AnyObject, what: Sel) -> R {
        // SAFETY: on arm64 every message goes through this one function, called as the method itself would be.
        let send: unsafe extern "C-unwind" fn(*const AnyObject, Sel) -> R = unsafe { std::mem::transmute(objc2::ffi::objc_msgSend as *const c_void) };
        // SAFETY: promised by the caller.
        unsafe { send(to, what) }
    }

    /// The `matrix` of a transform. Four vectors come back in four registers, which Rust's own calls don't know of.
    ///
    /// # Safety
    /// `transform` is an MDLTransformComponent.
    unsafe fn matrix_of(transform: &AnyObject) -> Matrix {
        let (a, b, c, d): (float32x4_t, float32x4_t, float32x4_t, float32x4_t);
        // SAFETY: an ordinary call, with everything a call may change marked so.
        unsafe {
            std::arch::asm!(
                "blr {send}",
                send = in(reg) objc2::ffi::objc_msgSend as *const c_void,
                inout("x0") std::ptr::from_ref(transform) => _,
                inout("x1") std::mem::transmute::<Sel, *const c_void>(sel!(matrix)) => _,
                out("v0") a, out("v1") b, out("v2") c, out("v3") d,
                clobber_abi("C"),
            );
        }
        [a, b, c, d].map(floats)
    }

    fn floats(v: float32x4_t) -> [f32; 4] {
        // SAFETY: both are four floats.
        unsafe { std::mem::transmute(v) }
    }

    fn times(a: &Matrix, b: &Matrix) -> Matrix {
        std::array::from_fn(|c| std::array::from_fn(|r| (0..4).map(|k| a[k][r] * b[c][k]).sum()))
    }

    fn class(name: &std::ffi::CStr) -> Result<&'static AnyClass, String> {
        // SAFETY: a system framework, never unloaded.
        unsafe { libc::dlopen(c"/System/Library/Frameworks/ModelIO.framework/ModelIO".as_ptr(), libc::RTLD_LAZY) };
        AnyClass::get(name).ok_or("this Mac has no Model I/O".into())
    }

    #[derive(Default)]
    struct Reader {
        parts: Vec<Part>,
        pictures: Vec<Picture>,
        /// By texture object, so one that many parts share is read once.
        seen: HashMap<usize, Option<usize>>,
        triangles: usize,
    }

    pub fn model_io(path: &Path) -> Result<Reading, String> {
        let asset_class = class(c"MDLAsset")?;
        autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            // SAFETY: MDLAsset's own methods, with the types MDLAsset.h gives them.
            unsafe {
                let made: objc2::rc::Allocated<AnyObject> = msg_send![asset_class, alloc];
                let asset: Option<Retained<AnyObject>> = msg_send![made, initWithURL: &*url];
                let asset = asset.ok_or("it couldn't be read")?;
                let count: usize = msg_send![&asset, count];
                if count == 0 {
                    return Err("it's damaged, or has nothing in it".into());
                }
                let _: () = msg_send![&asset, loadTextures];
                let up = floats(vector::<float32x4_t>(&asset, sel!(upAxis)));
                let mut reader = Reader::default();
                for i in 0..count {
                    let object: Option<Retained<AnyObject>> = msg_send![&asset, objectAtIndex: i];
                    if let Some(object) = object {
                        reader.object(&object, &STILL, &mut Vec::new())?;
                    }
                }
                Ok(Reading { parts: reader.parts, pictures: reader.pictures, z_up: up[2].abs() > 0.5 })
            }
        })
    }

    impl Reader {
        /// # Safety
        /// `object` is an MDLObject.
        unsafe fn object(&mut self, object: &AnyObject, parent: &Matrix, names: &mut Vec<String>) -> Result<(), String> {
            // Nobody's scan goes this deep; a file that goes round in circles does.
            if names.len() > 64 {
                return Err("its parts are inside each other without end".into());
            }
            // SAFETY: MDLObject's own methods, with the types MDLObject.h and MDLTransform.h give them.
            unsafe {
                let hidden: bool = msg_send![object, hidden];
                if hidden {
                    return Ok(());
                }
                let name: Option<Retained<NSString>> = msg_send![object, name];
                names.push(name.map(|n| n.to_string()).unwrap_or_default());
                let transform: Option<Retained<AnyObject>> = msg_send![object, transform];
                let matrix = transform.map_or(*parent, |t| times(parent, &matrix_of(&t)));
                let is_mesh: bool = msg_send![object, isKindOfClass: class(c"MDLMesh")?];
                if is_mesh {
                    self.mesh(object, matrix, names)?;
                }
                // One that stands for another, drawn here as well.
                let instance: Option<Retained<AnyObject>> = msg_send![object, instance];
                if let Some(instance) = instance {
                    self.object(&instance, &matrix, names)?;
                }
                let children: Option<Retained<AnyObject>> = msg_send![object, children];
                if let Some(children) = children {
                    let objects: Retained<AnyObject> = msg_send![&children, objects];
                    let count: usize = msg_send![&objects, count];
                    for i in 0..count {
                        let child: Retained<AnyObject> = msg_send![&objects, objectAtIndex: i];
                        self.object(&child, &matrix, names)?;
                    }
                }
                names.pop();
            }
            Ok(())
        }

        /// One attribute of each vertex, as `N` floats.
        ///
        /// # Safety
        /// `mesh` is an MDLMesh, and `format` that many floats.
        unsafe fn attribute<const N: usize>(mesh: &AnyObject, name: &str, format: usize) -> Option<Vec<[f32; N]>> {
            // SAFETY: MDLMesh's own methods. The data is read within the buffer size it gives.
            unsafe {
                let count: usize = msg_send![mesh, vertexCount];
                let data: Option<Retained<AnyObject>> = msg_send![mesh, vertexAttributeDataForAttributeNamed: &*NSString::from_str(name), asFormat: format];
                let data = data?;
                let start: *mut c_void = msg_send![&data, dataStart];
                let start = start.cast::<u8>();
                let stride: usize = msg_send![&data, stride];
                let size: usize = msg_send![&data, bufferSize];
                let own = N * 4;
                if start.is_null() || count == 0 || (count - 1).checked_mul(stride)?.checked_add(own)? > size {
                    return None;
                }
                Some((0..count).map(|i| start.add(i * stride).cast::<[f32; N]>().read_unaligned()).collect())
            }
        }

        /// # Safety
        /// `mesh` is an MDLMesh.
        unsafe fn mesh(&mut self, mesh: &AnyObject, matrix: Matrix, names: &[String]) -> Result<(), String> {
            // SAFETY: MDLMesh's and MDLSubmesh's own methods, with the types their headers give them.
            unsafe {
                let Some(points) = Self::attribute::<3>(mesh, "position", FLOAT3) else { return Ok(()) };
                let there = |name: &str| {
                    let layout: Option<Retained<AnyObject>> = msg_send![mesh, vertexDescriptor];
                    let named: Option<Retained<AnyObject>> = layout.and_then(|l| msg_send![&l, attributeNamed: &*NSString::from_str(name)]);
                    named.is_some_and(|a| {
                        let format: usize = msg_send![&a, format];
                        format != 0
                    })
                };
                let get = |name: &str| there(name).then(|| Self::attribute::<3>(mesh, name, FLOAT3)).flatten();
                let (normals, colors) = (get("normal"), get("color"));
                let uv = there("textureCoordinate").then(|| Self::attribute::<2>(mesh, "textureCoordinate", FLOAT2)).flatten();
                let mut faces = Vec::new();
                let submeshes: Option<Retained<AnyObject>> = msg_send![mesh, submeshes];
                let Some(submeshes) = submeshes else { return Ok(()) };
                let count: usize = msg_send![&submeshes, count];
                for i in 0..count {
                    let mut submesh: Retained<AnyObject> = msg_send![&submeshes, objectAtIndex: i];
                    let kind: isize = msg_send![&submesh, geometryType];
                    if kind != TRIANGLES {
                        let made: objc2::rc::Allocated<AnyObject> = msg_send![class(c"MDLSubmesh")?, alloc];
                        let cut: Option<Retained<AnyObject>> = msg_send![made, initWithMDLSubmesh: &*submesh, indexType: INDEX_32, geometryType: TRIANGLES];
                        let Some(cut) = cut else { continue };
                        submesh = cut;
                    }
                    let count: usize = msg_send![&submesh, indexCount];
                    self.triangles += count / 3;
                    if self.triangles > MOST {
                        return Err("it has too many triangles. Export it with less detail.".into());
                    }
                    let buffer: Option<Retained<AnyObject>> = msg_send![&submesh, indexBufferAsIndexType: INDEX_32];
                    let Some(buffer) = buffer else { continue };
                    let length: usize = msg_send![&buffer, length];
                    let map: Retained<AnyObject> = msg_send![&buffer, map];
                    let bytes: *mut c_void = msg_send![&map, bytes];
                    let bytes = bytes.cast::<u8>();
                    if bytes.is_null() || length < count * 4 {
                        continue;
                    }
                    let index = |i: usize| bytes.add(i * 4).cast::<u32>().read_unaligned();
                    let triangles: Vec<[u32; 3]> =
                        (0..count / 3).map(|t| [index(t * 3), index(t * 3 + 1), index(t * 3 + 2)]).filter(|t| t.iter().all(|i| (*i as usize) < points.len())).collect();
                    let material: Option<Retained<AnyObject>> = msg_send![&submesh, material];
                    faces.push((triangles, material.map_or(Paint::Plain([200; 3]), |m| self.paint(&m))));
                }
                self.parts.push(Part { names: names.to_vec(), matrix, points, normals, uv, colors, faces });
            }
            Ok(())
        }

        /// # Safety
        /// `material` is an MDLMaterial.
        unsafe fn paint(&mut self, material: &AnyObject) -> Paint {
            let coded = |c: [f32; 3]| Paint::Plain(vixen_render::scene3d::encoded_rgb(c.map(|v| v.clamp(0.0, 1.0))));
            // SAFETY: MDLMaterial's and MDLMaterialProperty's own methods, with the types MDLMaterial.h gives them.
            unsafe {
                let property: Option<Retained<AnyObject>> = msg_send![material, propertyWithSemantic: BASE_COLOR];
                let Some(property) = property else { return Paint::Plain([200; 3]) };
                let kind: usize = msg_send![&property, type];
                match kind {
                    PROPERTY_TEXTURE => {
                        let sampler: Option<Retained<AnyObject>> = msg_send![&property, textureSamplerValue];
                        let texture: Option<Retained<AnyObject>> = sampler.and_then(|s| msg_send![&s, texture]);
                        let Some(texture) = texture else { return Paint::Plain([200; 3]) };
                        let key = Retained::as_ptr(&texture) as usize;
                        let known = self.seen.get(&key).copied().unwrap_or_else(|| {
                            let picture = picture(&texture).map(|p| {
                                self.pictures.push(p);
                                self.pictures.len() - 1
                            });
                            self.seen.insert(key, picture);
                            picture
                        });
                        known.map_or(Paint::Plain([200; 3]), Paint::Picture)
                    }
                    PROPERTY_FLOAT3 | PROPERTY_FLOAT4 => {
                        let what = if kind == PROPERTY_FLOAT3 { sel!(float3Value) } else { sel!(float4Value) };
                        let [r, g, b, _] = floats(vector(&property, what));
                        coded([r, g, b])
                    }
                    PROPERTY_COLOR => {
                        let color: *const c_void = {
                            let send: unsafe extern "C-unwind" fn(*const AnyObject, Sel) -> *const c_void = std::mem::transmute(objc2::ffi::objc_msgSend as *const c_void);
                            send(&*property, sel!(color))
                        };
                        if color.is_null() || CGColorGetNumberOfComponents(color) < 3 {
                            return Paint::Plain([200; 3]);
                        }
                        let parts = std::slice::from_raw_parts(CGColorGetComponents(color), 3);
                        coded([parts[0] as f32, parts[1] as f32, parts[2] as f32])
                    }
                    _ => Paint::Plain([200; 3]),
                }
            }
        }
    }

    /// # Safety
    /// `texture` is an MDLTexture.
    unsafe fn picture(texture: &AnyObject) -> Option<Picture> {
        // SAFETY: MDLTexture's own methods, with the types MDLTexture.h gives them. Rows are read within the data's length.
        unsafe {
            let data: Option<Retained<AnyObject>> = msg_send![texture, texelDataWithTopLeftOrigin];
            let data = data?;
            let [width, height]: [i32; 2] = std::mem::transmute(vector::<int32x2_t>(texture, sel!(dimensions)));
            let (row, channels, encoding): (isize, usize, isize) = (msg_send![texture, rowStride], msg_send![texture, channelCount], msg_send![texture, channelEncoding]);
            let deep = match encoding {
                ENCODING_8 => 1,
                ENCODING_16 => 2,
                _ => return None,
            };
            let (width, height, row) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?, usize::try_from(row).ok()?);
            let length: usize = msg_send![&data, length];
            let bytes: *const c_void = msg_send![&data, bytes];
            let bytes = bytes.cast::<u8>();
            if width == 0 || height == 0 || channels == 0 || bytes.is_null() || row < width * channels * deep || row.checked_mul(height)? > length {
                return None;
            }
            let bytes = std::slice::from_raw_parts(bytes, length);
            let by = width.max(height).div_ceil(WIDEST);
            let (w, h) = (width / by, height / by);
            let mut colors = Vec::with_capacity(w * h);
            for y in 0..h {
                for x in 0..w {
                    let mut sum = [0u32; 3];
                    for (dy, dx) in (0..by).flat_map(|dy| (0..by).map(move |dx| (dy, dx))) {
                        let at = (y * by + dy) * row + (x * by + dx) * channels * deep;
                        // The high byte of a 16-bit one comes second.
                        for (c, held) in sum.iter_mut().enumerate() {
                            let channel = if channels >= 3 { c } else { 0 };
                            *held += u32::from(bytes[at + channel * deep + deep - 1]);
                        }
                    }
                    colors.push(sum.map(|s| (s / (by * by) as u32) as u8));
                }
            }
            (w > 0 && h > 0).then_some(Picture { width: w, height: h, colors })
        }
    }
}
