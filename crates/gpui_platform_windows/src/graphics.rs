use std::rc::Rc;

use anyhow::Result;
use gpui::{DevicePixels, GpuSpecs, PlatformAtlas, Scene, Size, WindowBackgroundAppearance};
use windows::Win32::Foundation::HWND;

#[cfg(feature = "windows-wgpu")]
pub(crate) mod native;

pub(crate) const WINDOWING_REQUIRES_D3D11: &str = "Windows windowing requires the `d3d11` feature";

#[cfg(feature = "d3d11")]
pub(crate) use gpui_renderer_d3d11::D3D11Session as GraphicsSession;

#[cfg(not(feature = "d3d11"))]
#[derive(Clone)]
pub(crate) enum GraphicsSession {}

#[cfg(not(feature = "d3d11"))]
impl GraphicsSession {
    pub(crate) fn new(_disable_direct_composition: bool) -> Result<Self> {
        anyhow::bail!(WINDOWING_REQUIRES_D3D11)
    }

    pub(crate) fn device_monitor(
        &self,
        _on_recovered: impl Fn(&Self) + Send + 'static,
    ) -> fn() -> Result<()> {
        match *self {}
    }

    fn uses_direct_composition(&self) -> bool {
        match *self {}
    }
}

/// Hidden Win32 tests use the real window procedure without creating a swap chain.
#[derive(Clone)]
pub(crate) enum WindowGraphics {
    D3D11(GraphicsSession),
    #[cfg(feature = "windows-wgpu")]
    Native(native::NativeSession),
    #[cfg(test)]
    Unrendered,
}

impl WindowGraphics {
    pub(crate) fn uses_direct_composition(&self) -> bool {
        match *self {
            Self::D3D11(ref session) => session.uses_direct_composition(),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(_) => false,
            #[cfg(test)]
            Self::Unrendered => false,
        }
    }

    pub(crate) fn create_renderer(&self, _hwnd: HWND) -> Result<GraphicsRenderer> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref session) => {
                let params = crate::direct_write::system_font_rendering_params();
                Ok(GraphicsRenderer::D3D11(
                    session.create_renderer(_hwnd, params.into())?,
                ))
            }
            #[cfg(not(feature = "d3d11"))]
            Self::D3D11(ref session) => match *session {},
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref session) => Ok(GraphicsRenderer::Native(Box::new(
                native::NativeWindow::new(session, _hwnd)
                    .map_err(|e| e.context(native::SurfaceInitialization))?,
            ))),
            #[cfg(test)]
            Self::Unrendered => Ok(GraphicsRenderer::Unrendered),
        }
    }
}

pub(crate) enum GraphicsRenderer {
    #[cfg(feature = "d3d11")]
    D3D11(gpui_renderer_d3d11::D3D11Renderer),
    #[cfg(feature = "windows-wgpu")]
    Native(Box<native::NativeWindow>),
    #[cfg(test)]
    Unrendered,
}

impl GraphicsRenderer {
    pub(crate) fn supports_subpixel_rendering(&self) -> bool {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(_) => true,
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref window) => window.renderer.supports_dual_source_blending(),
            #[cfg(test)]
            Self::Unrendered => true,
        }
    }

    #[cfg(feature = "windows-wgpu")]
    pub(crate) fn native_device_lost(&self) -> bool {
        matches!(self, Self::Native(window) if window.renderer.device_lost())
    }

    #[cfg(feature = "d3d11")]
    pub(crate) fn recover(&mut self, session: &GraphicsSession) -> Option<Result<()>> {
        match self {
            Self::D3D11(renderer) => Some(session.recover_renderer(renderer)),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(_) => None,
            #[cfg(test)]
            Self::Unrendered => None,
        }
    }

    pub(crate) fn mark_drawable(&mut self) {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.mark_drawable(),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(_) => {}
            #[cfg(test)]
            Self::Unrendered => {}
        }
    }

    pub(crate) fn resize(&mut self, _size: Size<DevicePixels>) {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.resize(_size),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref mut window) => window.resize(_size),
            #[cfg(test)]
            Self::Unrendered => {}
        }
    }

    pub(crate) fn draw(
        &mut self,
        _scene: &Scene,
        _background: WindowBackgroundAppearance,
    ) -> Result<gpui::DrawOutcome> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer
                .draw(_scene, _background)
                .map(|_| gpui::DrawOutcome::Presented),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref mut window) => window.draw(_scene),
            #[cfg(test)]
            Self::Unrendered => Ok(gpui::DrawOutcome::Presented),
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn render_to_image(
        &mut self,
        _scene: &Scene,
        _background: WindowBackgroundAppearance,
    ) -> Result<gpui::BgraImage> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref mut renderer) => renderer.render_to_image(_scene, _background),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref mut window) => window.renderer.render_to_image(_scene, _background),
            #[cfg(test)]
            Self::Unrendered => anyhow::bail!("Cannot capture an unrendered test window"),
        }
    }

    pub(crate) fn sprite_atlas(&self) -> Rc<dyn PlatformAtlas> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref renderer) => renderer.sprite_atlas(),
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref window) => window.renderer.sprite_atlas().clone(),
            #[cfg(test)]
            Self::Unrendered => Rc::new(gpui::HeadlessAtlas::default()),
        }
    }

    pub(crate) fn gpu_specs(&self) -> Option<GpuSpecs> {
        match *self {
            #[cfg(feature = "d3d11")]
            Self::D3D11(ref renderer) => {
                gpui_util::ResultExt::log_err(renderer.gpu_specs()).map(|mut specs| {
                    specs.driver_name.insert_str(0, "d3d11: ");
                    specs
                })
            }
            #[cfg(feature = "windows-wgpu")]
            Self::Native(ref window) => window.specs(),
            #[cfg(test)]
            Self::Unrendered => None,
        }
    }
}
