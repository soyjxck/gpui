use crate::D3D11Adapter;
use anyhow::{Context, Result};
use gpui_util::ResultExt;
use itertools::Itertools;
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::{
            D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        },
        Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_DEBUG,
            D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS, D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS,
            D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
        },
        Dxgi::{
            CreateDXGIFactory2, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_CREATE_FACTORY_DEBUG,
            DXGI_CREATE_FACTORY_FLAGS, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory6,
        },
    },
};

pub(crate) fn try_to_recover_from_device_lost<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    (0..5)
        .map(|i| {
            if i > 0 {
                // Add a small delay before retrying
                std::thread::sleep(std::time::Duration::from_millis(100 + i * 10));
            }
            f()
        })
        .find_or_last(Result::is_ok)
        .unwrap()
        .context("Failed to recover from lost DirectX device after multiple attempts")
}

#[derive(Clone)]
pub(crate) struct DirectXDevices {
    pub(crate) adapter: IDXGIAdapter1,
    pub(crate) dxgi_factory: IDXGIFactory6,
    pub(crate) device: ID3D11Device,
    pub(crate) device_context: ID3D11DeviceContext,
}

impl DirectXDevices {
    pub(crate) fn new(preference: D3D11Adapter) -> Result<Self> {
        let debug_layer_available = check_debug_layer_available();
        let dxgi_factory =
            get_dxgi_factory(debug_layer_available).context("Creating DXGI factory")?;
        let (adapter, device, device_context, feature_level) =
            get_adapter(&dxgi_factory, debug_layer_available, preference, |index| {
                // SAFETY: The factory stays live through enumeration and returns owned adapters.
                unsafe { dxgi_factory.EnumAdapters1(index) }
            })
            .context("Getting DXGI adapter")?;
        match feature_level {
            D3D_FEATURE_LEVEL_11_1 => {
                log::info!("Created device with Direct3D 11.1 feature level.")
            }
            D3D_FEATURE_LEVEL_11_0 => {
                log::info!("Created device with Direct3D 11.0 feature level.")
            }
            D3D_FEATURE_LEVEL_10_1 => {
                log::info!("Created device with Direct3D 10.1 feature level.")
            }
            _ => unreachable!(),
        }

        Ok(Self {
            adapter,
            dxgi_factory,
            device,
            device_context,
        })
    }
}

#[inline]
fn check_debug_layer_available() -> bool {
    #[cfg(debug_assertions)]
    {
        use windows::Win32::Graphics::Dxgi::{DXGIGetDebugInterface1, IDXGIInfoQueue};

        // SAFETY: Zero is the reserved flags value. The returned interface is owned.
        unsafe { DXGIGetDebugInterface1::<IDXGIInfoQueue>(0) }
            .log_err()
            .is_some()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

#[inline]
fn get_dxgi_factory(debug_layer_available: bool) -> Result<IDXGIFactory6> {
    let factory_flag = if debug_layer_available {
        DXGI_CREATE_FACTORY_DEBUG
    } else {
        #[cfg(debug_assertions)]
        log::warn!(
            "Failed to get DXGI debug interface. DirectX debugging features will be disabled."
        );
        DXGI_CREATE_FACTORY_FLAGS::default()
    };
    // SAFETY: The flags are supported factory flags and the result is an owned interface.
    unsafe { Ok(CreateDXGIFactory2(factory_flag)?) }
}

#[inline]
fn get_adapter(
    dxgi_factory: &IDXGIFactory6,
    debug_layer_available: bool,
    preference: D3D11Adapter,
    mut enumerate: impl FnMut(u32) -> windows::core::Result<IDXGIAdapter1>,
) -> Result<(
    IDXGIAdapter1,
    ID3D11Device,
    ID3D11DeviceContext,
    D3D_FEATURE_LEVEL,
)> {
    match preference {
        D3D11Adapter::PreferHardware => {
            for index in 0.. {
                let adapter = match enumerate(index) {
                    Ok(adapter) => adapter,
                    Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(error) => {
                        log::warn!("DXGI adapter enumeration failed: {error}");
                        break;
                    }
                };
                // SAFETY: The adapter owns a live DXGI interface.
                let Some(desc) = (unsafe { adapter.GetDesc1() }).log_err() else {
                    continue;
                };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                if let Some((device, context, level)) =
                    get_device(&adapter, debug_layer_available).log_err()
                {
                    let name = String::from_utf16_lossy(&desc.Description);
                    log::info!("Using GPU: {}", name.trim_end_matches('\0'));
                    return Ok((adapter, device, context, level));
                }
            }
            log::warn!("No usable D3D11 hardware adapter, falling back to WARP");
        }
        D3D11Adapter::Warp => log::info!("Using requested D3D11 WARP software renderer"),
    }

    // SAFETY: The factory is live and returns an owned reference to the WARP adapter.
    let adapter = unsafe { dxgi_factory.EnumWarpAdapter::<IDXGIAdapter1>() }
        .context("Getting the D3D11 WARP adapter")?;
    let (device, context, level) =
        get_device(&adapter, debug_layer_available).context("Creating the D3D11 WARP device")?;
    Ok((adapter, device, context, level))
}

#[inline]
fn get_device(
    adapter: &IDXGIAdapter1,
    debug_layer_available: bool,
) -> Result<(ID3D11Device, ID3D11DeviceContext, D3D_FEATURE_LEVEL)> {
    let mut device = None;
    let mut context = None;
    let mut feature_level = D3D_FEATURE_LEVEL::default();
    let device_flags = if debug_layer_available {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_DEBUG
    } else {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT
    };
    // SAFETY: Both hardware and WARP use an explicit live adapter with UNKNOWN driver
    // type. The feature levels and all output pointers are valid for the call.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            device_flags,
            // 4x MSAA is required for Direct3D Feature Level 10.1 or better
            Some(&[
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
            ]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut feature_level),
            Some(&mut context),
        )?;
    }
    let device = device.context("D3D11CreateDevice returned no device")?;
    let context = context.context("D3D11CreateDevice returned no device context")?;
    let mut data = D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS::default();
    // SAFETY: The output type and byte count match the requested feature.
    unsafe {
        device
            .CheckFeatureSupport(
                D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                &mut data as *mut _ as _,
                std::mem::size_of::<D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS>() as u32,
            )
            .context("Checking GPU device feature support")?;
    }
    if data
        .ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
        .as_bool()
    {
        Ok((device, context, feature_level))
    } else {
        Err(anyhow::anyhow!(
            "Required feature StructuredBuffer is not supported by GPU/driver"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::core::Interface;

    #[test]
    fn no_hardware_creates_a_real_warp_device() -> Result<()> {
        let factory = get_dxgi_factory(false)?;
        // SAFETY: The factory is live and returns an owned adapter reference.
        let warp: IDXGIAdapter1 = unsafe { factory.EnumWarpAdapter()? };
        for include_software in [false, true] {
            let mut enumerated = 0;
            let (adapter, device, _, _) =
                get_adapter(&factory, false, D3D11Adapter::PreferHardware, |index| {
                    enumerated += 1;
                    if include_software && index == 0 {
                        return Ok(warp.clone());
                    }
                    Err(windows::core::Error::from_hresult(DXGI_ERROR_NOT_FOUND))
                })?;
            // Skip any enumerated software adapter and look for hardware until exhaustion.
            assert_eq!(enumerated, if include_software { 2 } else { 1 });
            let dxgi: IDXGIDevice = device.cast()?;
            // SAFETY: The device and adapters are live COM objects.
            unsafe {
                let expected = warp.GetDesc1()?.AdapterLuid;
                assert_eq!(adapter.GetDesc1()?.AdapterLuid, expected);
                assert_eq!(dxgi.GetAdapter()?.GetDesc()?.AdapterLuid, expected);
            }
        }
        Ok(())
    }
}
