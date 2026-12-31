//! Linux Wayland transparent overlay backend built directly on `meapet-layer-shell`.
//!
//! Uses `zwlr_layer_shell_v1` (`LayerShell` + RAII `LayerSurface`) for transparent
//! overlay presentation and compositor-level click-through on wlroots / Niri / Sway / Hyprland.

#![cfg(target_os = "linux")]

use meapet_layer_shell::{LayerShell, LayerSurface};

use crate::hit_mask::AlphaHitMask;
use crate::image_surface::PremultipliedFrame;
use crate::platform::BackendAttachOptions;
use crate::renderer::{
    HitTestProbeReport, NativeWindowInfo, PetRenderer, RenderBackendKind, WindowError,
};

/// Returns `true` when running inside a Wayland session (`WAYLAND_DISPLAY` or `XDG_SESSION_TYPE=wayland`).
pub fn is_wayland_session() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var("XDG_SESSION_TYPE")
        .map(|s| s.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
}

/// Wayland `zwlr_layer_shell_v1` backend wrapping `meapet-layer-shell`.
pub struct WaylandLayerBackend {
    surface: LayerSurface,
    position: (i32, i32),
    size: (u32, u32),
}

impl WaylandLayerBackend {
    pub fn attach(
        initial_mask: AlphaHitMask,
        options: BackendAttachOptions,
    ) -> Result<Self, WindowError> {
        LayerShell::init().map_err(|e| WindowError::Platform(e.to_string()))?;
        let width = initial_mask.width().max(1);
        let height = initial_mask.height().max(1);
        let surface = LayerSurface::new(
            width,
            height,
            options.initial_position.0,
            options.initial_position.1,
        )
        .map_err(|e| WindowError::Platform(e.to_string()))?;

        // A static sprite only submits one frame. The bridge deliberately drops
        // updates before the compositor acknowledges the initial configuration.
        wait_for_size(&surface, (width, height))?;
        set_silhouette(&surface, &initial_mask)?;
        surface
            .set_click_through(false)
            .map_err(|e| WindowError::Platform(e.to_string()))?;

        Ok(Self {
            surface,
            position: options.initial_position,
            size: (width, height),
        })
    }
}

fn set_silhouette(surface: &LayerSurface, mask: &AlphaHitMask) -> Result<(), WindowError> {
    let rects = mask
        .to_rects()
        .into_iter()
        .map(|r| meapet_layer_shell::InputRect {
            x: r.x,
            y: r.y,
            width: r.width as i32,
            height: r.height as i32,
        })
        .collect();
    surface
        .set_input_rects(rects)
        .map_err(|e| WindowError::Platform(e.to_string()))
}

fn wait_for_size(surface: &LayerSurface, size: (u32, u32)) -> Result<(), WindowError> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let actual = surface
            .logical_size()
            .map_err(|e| WindowError::Platform(e.to_string()))?;
        if actual == Some(size) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(WindowError::Platform(format!(
                "Wayland configure expected {size:?}, got {actual:?}"
            )));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl PetRenderer for WaylandLayerBackend {
    fn listen(
        &self,
        tx: std::sync::mpsc::Sender<meapet_layer_shell::PointerEvent>,
    ) -> Result<(), WindowError> {
        self.surface
            .listen(tx)
            .map_err(|e| WindowError::Platform(e.to_string()))
    }

    fn backend_kind(&self) -> RenderBackendKind {
        RenderBackendKind::LinuxWaylandLayer
    }

    fn present(
        &mut self,
        frame: &PremultipliedFrame,
        position: (i32, i32),
    ) -> Result<(), WindowError> {
        if (frame.width, frame.height) != self.size {
            self.surface
                .set_size(frame.width, frame.height)
                .map_err(|e| WindowError::Platform(e.to_string()))?;
            self.size = (frame.width, frame.height);
            wait_for_size(&self.surface, self.size)?;
        }
        if position != self.position {
            self.surface
                .set_position(position.0, position.1)
                .map_err(|e| WindowError::Platform(e.to_string()))?;
            self.position = position;
        }
        // `meapet-layer-shell` expects straight RGBA8888 (per spec §6.2 for wlroots/niri).
        self.surface
            .update_pixels(&frame.straight_rgba, frame.width, frame.height)
            .map_err(|e| WindowError::Platform(e.to_string()))?;
        Ok(())
    }

    fn set_position(&mut self, x: i32, y: i32) -> Result<(), WindowError> {
        self.surface
            .set_position(x, y)
            .map_err(|e| WindowError::Platform(e.to_string()))?;
        self.position = (x, y);
        Ok(())
    }

    fn update_hit_mask(&mut self, mask: AlphaHitMask) -> Result<(), WindowError> {
        set_silhouette(&self.surface, &mask)
    }

    fn set_standby_click_through(&mut self, enabled: bool) -> Result<(), WindowError> {
        self.surface
            .set_click_through(enabled)
            .map_err(|e| WindowError::Platform(e.to_string()))
    }

    fn inspect_native_state(&self) -> NativeWindowInfo {
        let (w, h) = self
            .surface
            .logical_size()
            .ok()
            .flatten()
            .unwrap_or(self.size);
        NativeWindowInfo {
            backend: "linux_wayland_layer_shell".to_string(),
            native_handle: self.surface.handle().raw(),
            x: self.position.0,
            y: self.position.1,
            width: w,
            height: h,
            ..NativeWindowInfo::default()
        }
    }

    fn probe_live_hit_test(&self, _mask: &AlphaHitMask) -> Option<HitTestProbeReport> {
        None
    }
}

impl Drop for WaylandLayerBackend {
    fn drop(&mut self) {
        // LayerSurface's own Drop destroys the surface handle; finalize bridge cleanly if idle.
        let _ = self.surface.clear();
    }
}
