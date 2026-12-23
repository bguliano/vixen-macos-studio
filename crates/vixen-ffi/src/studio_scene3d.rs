//! Studio: the 3D Preview window. Its edits are display commands (`studio_display_command`), shared with agents; this adds
//! what the window reads and the view that draws into its layer. Light data never crosses to Swift.
use crate::core::{FfiError, VixenCore};
use std::sync::Arc;
use vixen_session::studio_scene3d::{self as scene3d, live::View};

#[uniffi::export]
impl VixenCore {
    /// `{items: [{id, name, objects, lights, linkedLights, cameras}], problem, readOnly}`.
    pub fn studio_3d_list(&self) -> String {
        scene3d::list(&self.inner).to_string()
    }
    /// A whole scene, as the `preview3d_get` tool returns it.
    pub fn studio_3d_scene(&self, id: String) -> Result<String, FfiError> {
        scene3d::describe(&self.inner, &id).map(|v| v.to_string()).map_err(FfiError::new)
    }
    /// Elements and groups a light can show: `{items: [{id, name, parent, lights}], total}`.
    pub fn studio_3d_elements(&self, search: String, limit: u32) -> String {
        scene3d::elements(&self.inner, &search, limit as usize).to_string()
    }
    /// `{undo, redo}`: the newest shared step when it's a 3D one, else null.
    pub fn studio_3d_history(&self) -> String {
        scene3d::history(&self.inner).to_string()
    }
    /// Takes back, or does again, the step `studio_3d_history` names.
    pub fn studio_3d_step(&self, redo: bool) -> Result<(), FfiError> {
        scene3d::step(&self.inner, redo).map(|_| ()).map_err(FfiError::new)
    }
    /// A view drawing into a live `CAMetalLayer`. `listener` hears of every change to the scenes or the display while it's open.
    pub fn studio_open_3d_view(&self, metal_layer: u64, width_px: u32, height_px: u32, listener: Arc<dyn Studio3dListener>) -> Result<Arc<Studio3dView>, FfiError> {
        let readable = std::env::var_os("VIXEN_UI_TEST").is_some() && std::env::var_os("VIXEN_PREVIEW_READ_PIXELS").is_some();
        // SAFETY: the window passes its own layer's address and keeps the layer for as long as this view.
        let view = unsafe { View::on_layer(self.inner.clone(), metal_layer as usize as *mut std::ffi::c_void, width_px, height_px, readable) }.map_err(FfiError::new)?;
        let listener: Arc<dyn Fn() + Send + Sync> = Arc::new(move || listener.changed());
        self.inner.studio_display.scene3d.listen(&listener);
        Ok(Arc::new(Studio3dView { view, _listener: listener }))
    }
}

/// Called on the thread that made the change, inside it: hop to the main actor before reading anything.
#[uniffi::export(with_foreign)]
pub trait Studio3dListener: Send + Sync {
    fn changed(&self);
}

#[derive(uniffi::Record)]
pub struct Studio3dStats {
    pub frames_rendered: u64,
    pub last_frame_cpu_ms: f64,
    pub last_error: Option<String>,
}

/// One open 3D view. Dropping it stops its renderer and takes it off the frame stream.
#[derive(uniffi::Object)]
pub struct Studio3dView {
    view: Arc<View>,
    _listener: Arc<dyn Fn() + Send + Sync>,
}

#[uniffi::export]
impl Studio3dView {
    /// Shows a scene from its first saved view.
    pub fn show(&self, scene: String) -> Result<(), FfiError> {
        self.view.show(&scene).map_err(FfiError::new)
    }
    /// Pointer movement in points, for each of these two.
    pub fn turn(&self, dx: f32, dy: f32) {
        self.view.turn(dx, dy);
    }
    pub fn pan(&self, dx: f32, dy: f32) {
        self.view.pan(dx, dy);
    }
    /// Above 1 comes closer.
    pub fn zoom(&self, factor: f32) {
        self.view.zoom(factor);
    }
    /// A saved view by id, or the whole scene for nil.
    pub fn go_to(&self, camera: Option<String>) -> Result<(), FfiError> {
        self.view.go_to(camera.as_deref()).map_err(FfiError::new)
    }
    /// Room light as its slider moves, before the edit that keeps it.
    pub fn preview_ambient(&self, ambient: f32) {
        self.view.renderer().set_ambient(ambient);
    }
    /// Where the camera is now, as the fields `preview3d_edit` saves a view with: `{position, target, fieldOfView}`.
    pub fn camera(&self) -> String {
        let c = self.view.camera();
        let round = |v: [f32; 3]| v.map(|n| (f64::from(n) * 1000.0).round() / 1000.0);
        serde_json::json!({"position": round(c.eye), "target": round(c.target), "fieldOfView": c.field_of_view}).to_string()
    }
    pub fn resize(&self, width_px: u32, height_px: u32, height_pt: f32) {
        self.view.resize(width_px, height_px, height_pt);
    }
    /// The lights in the picture, for VoiceOver and the keyboard: `[{id, label, x, y, size}]`, points from the top left.
    pub fn light_items(&self, width_pt: f32) -> String {
        self.view.light_items(width_pt).to_string()
    }
    /// A window that comes back on screen asks for a frame.
    pub fn redraw(&self) {
        self.view.renderer().request_redraw();
    }
    pub fn stats(&self) -> Studio3dStats {
        let s = self.view.renderer().stats();
        Studio3dStats { frames_rendered: s.frames_rendered, last_frame_cpu_ms: s.last_frame_cpu.as_secs_f64() * 1000.0, last_error: s.last_error }
    }
    /// The last frame as RGBA. Waits; only in a UI test that asked for readable frames.
    pub fn read_pixels(&self) -> Vec<u8> {
        self.view.renderer().read_pixels()
    }
}
