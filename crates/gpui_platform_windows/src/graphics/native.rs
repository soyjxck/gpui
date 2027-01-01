use anyhow::{Context, Result, ensure};
use gpui::{DevicePixels, GpuSpecs, Scene, Size, size};
use gpui_renderer_wgpu::{
    DeviceErrorState, GpuContext, WgpuAtlas, WgpuContext, WgpuRenderer, WgpuSurfaceConfig, wgpu,
};
use parking_lot::RwLock;
use raw_window_handle::{Win32WindowHandle, WindowsDisplayHandle};
use std::{num::NonZeroIsize, rc::Rc, sync::Arc};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::GetClientRect,
};

#[derive(Debug)]
pub(crate) struct SurfaceInitialization;

impl std::fmt::Display for SurfaceInitialization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("initializing the Win32 wgpu renderer")
    }
}

#[derive(Clone)]
pub(crate) struct NativeSession {
    backend: wgpu::Backend,
    context: GpuContext,
    #[cfg(test)]
    pub(crate) fail_surface: bool,
}

impl NativeSession {
    pub(crate) fn detach(&self) {
        self.context.borrow_mut().take();
    }

    pub(crate) fn requested() -> Option<Self> {
        let value = std::env::var("GPUI_WINDOWS_RENDERER").ok()?;
        Self::from_preference(&value)
    }

    fn from_preference(value: &str) -> Option<Self> {
        let backend = match value {
            "d3d11" => return None,
            "vulkan" => wgpu::Backend::Vulkan,
            "dx12" => wgpu::Backend::Dx12,
            "gl" | "opengl" => wgpu::Backend::Gl,
            _ => {
                log::warn!("Unknown GPUI_WINDOWS_RENDERER={value:?}; using D3D11");
                return None;
            }
        };
        Some(Self {
            backend,
            context: Default::default(),
            #[cfg(test)]
            fail_surface: false,
        })
    }

    fn attach(
        &self,
        hwnd: HWND,
        size: Size<DevicePixels>,
        previous: Option<Rc<WgpuAtlas>>,
    ) -> Result<(WgpuRenderer, Arc<DeviceErrorState>)> {
        #[cfg(test)]
        ensure!(!self.fail_surface, "injected surface failure");
        let config = WgpuSurfaceConfig {
            size,
            transparent: false,
            preferred_present_mode: None,
        };
        let mut shared = self.context.borrow_mut();
        if shared.as_ref().is_some_and(WgpuContext::device_lost) {
            *shared = None;
        }
        let instance = match shared.as_ref() {
            Some(context) => context.instance.clone(),
            None => wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: self.backend.into(),
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            }),
        };
        let handle = NonZeroIsize::new(hwnd.0 as isize).context("null HWND")?;
        let mut raw = Win32WindowHandle::new(handle);
        raw.hinstance = Some(
            NonZeroIsize::new(crate::window::get_module_handle().0 as isize)
                .context("missing Win32 module handle")?,
        );
        // SAFETY: Creation and recovery run on the HWND owner thread.
        // WM_DESTROY releases the surface before the handle becomes invalid.
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(WindowsDisplayHandle::new().into()),
                raw_window_handle: raw.into(),
            })?
        };
        let first = shared.is_none();
        let context = match shared.as_ref() {
            Some(context) => {
                context.check_compatible_with_surface(&surface)?;
                context
            }
            // A requested WGL driver can be a software implementation such
            // as Mesa LLVMpipe. Keep Vulkan and DX12 hardware-only.
            None if self.backend == wgpu::Backend::Gl => {
                shared.insert(WgpuContext::new(instance, &surface, &config, None)?)
            }
            None => shared.insert(WgpuContext::new_rejecting_software(
                instance, &surface, &config, None,
            )?),
        };
        let info = context.adapter.get_info();
        ensure!(
            info.backend == self.backend,
            "unexpected backend: {:?}",
            info.backend
        );
        ensure!(
            self.backend == wgpu::Backend::Gl || context.supports_dual_source_blending(),
            "adapter lacks dual-source text blending"
        );
        let atlas = match previous {
            None => Rc::new(WgpuAtlas::from_context(context)),
            Some(atlas) => {
                atlas.handle_device_lost(context);
                atlas
            }
        };
        let mut renderer =
            WgpuRenderer::from_win32_surface(context, surface, config, first, atlas)?;
        let params: gpui_renderer_d3d11::FontRenderingParams =
            crate::direct_write::system_font_rendering_params().into();
        renderer.set_direct_write_params(
            params.gamma_ratios,
            params.grayscale_enhanced_contrast,
            params.subpixel_enhanced_contrast,
            params.is_bgr,
        );
        log::info!("Win32 {:?}: {}", info.backend, info.name);
        Ok((renderer, context.errors().clone()))
    }
}

/// Each HWND keeps watching its own device until it has adopted the replacement.
/// Another window may already have replaced the session's shared context.
#[derive(Clone)]
pub(crate) struct DeviceWatch(Arc<RwLock<Arc<DeviceErrorState>>>);

impl DeviceWatch {
    pub(crate) fn lost(&self) -> bool {
        self.0.read().device_lost()
    }
}

pub(crate) struct NativeWindow {
    pub renderer: WgpuRenderer,
    pub(crate) watch: DeviceWatch,
    session: NativeSession,
    hwnd: HWND,
    size: Size<DevicePixels>,
}

impl NativeWindow {
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn simulate_device_loss(&self) {
        self.session
            .context
            .borrow()
            .as_ref()
            .unwrap()
            .errors()
            .simulate_device_loss();
    }

    pub(crate) fn new(session: &NativeSession, hwnd: HWND) -> Result<Self> {
        let mut rect = RECT::default();
        // SAFETY: Called during creation with a live HWND and writable RECT.
        unsafe { GetClientRect(hwnd, &mut rect)? };
        let size = size(
            DevicePixels(rect.right.max(1)),
            DevicePixels(rect.bottom.max(1)),
        );
        let (renderer, errors) = session.attach(hwnd, size, None)?;
        Ok(Self {
            renderer,
            watch: DeviceWatch(Arc::new(RwLock::new(errors))),
            session: session.clone(),
            hwnd,
            size,
        })
    }

    pub(crate) fn resize(&mut self, size: Size<DevicePixels>) {
        if size.width.0 > 0 && size.height.0 > 0 {
            self.size = size;
            if !self.renderer.device_lost() {
                self.renderer.update_drawable_size(size);
            }
        }
    }

    pub(crate) fn draw(&mut self, scene: &Scene) -> Result<gpui::DrawOutcome> {
        if self.renderer.device_lost() {
            self.renderer.destroy();
            let atlas = self.renderer.sprite_atlas().clone();
            let (renderer, errors) = self.session.attach(self.hwnd, self.size, Some(atlas))?;
            self.renderer = renderer;
            *self.watch.0.write() = errors;
            return Ok(gpui::DrawOutcome::Deferred);
        }
        Ok(if self.renderer.draw(scene) {
            gpui::DrawOutcome::Presented
        } else {
            gpui::DrawOutcome::Deferred
        })
    }

    pub(crate) fn specs(&self) -> Option<GpuSpecs> {
        let mut specs = self.renderer.gpu_specs()?;
        let api = self.session.backend.to_str();
        specs.driver_name = format!("{api}: {}", specs.driver_name);
        Some(specs)
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeSession, wgpu::Backend};

    #[test]
    fn native_renderer_selection_accepts_both_opengl_names() {
        for (value, expected) in [
            ("gl", Some(Backend::Gl)),
            ("opengl", Some(Backend::Gl)),
            ("dx12", Some(Backend::Dx12)),
            ("vulkan", Some(Backend::Vulkan)),
            ("d3d11", None),
            ("unknown", None),
        ] {
            let selected = NativeSession::from_preference(value);
            assert_eq!(selected.map(|session| session.backend), expected, "{value}");
        }
    }
}
