//! Cheap screen brightness sampling with DXGI Desktop Duplication.
//! The frame is downsampled on the GPU (mip chain) so only a ~64 px wide
//! image is copied back to the CPU.

use super::monitors::wide_to_string;
use crate::dimming::{FrameStats, stats_from_bgra};
use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub struct Capturer {
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    mips: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    staging: ID3D11Texture2D,
    level: u32,
    small_w: u32,
    small_h: u32,
    _device: ID3D11Device,
}

/// The mip level whose width is closest to (but not below) ~64 px.
pub fn pick_level(width: u32) -> u32 {
    let mut level = 0;
    while (width >> (level + 1)) >= 64 {
        level += 1;
    }
    level
}

impl Capturer {
    pub fn new(gdi_name: &str) -> Result<Capturer> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let mut j = 0;
                while let Ok(output) = adapter.EnumOutputs(j) {
                    j += 1;
                    let desc = output.GetDesc()?;
                    if wide_to_string(&desc.DeviceName).eq_ignore_ascii_case(gdi_name) {
                        return Self::for_output(&adapter, &output);
                    }
                }
            }
            bail!("no DXGI output for {gdi_name}")
        }
    }

    unsafe fn for_output(adapter: &IDXGIAdapter1, output: &IDXGIOutput) -> Result<Capturer> {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device: ID3D11Device = device.context("no d3d device")?;
            let ctx = ctx.context("no d3d context")?;
            let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
            let mode = dup.GetDesc().ModeDesc;
            if mode.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                bail!("unsupported desktop format {:?} (HDR?)", mode.Format);
            }
            let (w, h) = (mode.Width, mode.Height);
            let level = pick_level(w);

            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: level + 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            };
            let mut mips = None;
            device.CreateTexture2D(&desc, None, Some(&mut mips))?;
            let mips = mips.context("mip texture")?;
            let mut srv = None;
            device.CreateShaderResourceView(&mips, None, Some(&mut srv))?;

            let (small_w, small_h) = ((w >> level).max(1), (h >> level).max(1));
            let sdesc = D3D11_TEXTURE2D_DESC {
                Width: small_w,
                Height: small_h,
                MipLevels: 1,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..desc
            };
            let mut staging = None;
            device.CreateTexture2D(&sdesc, None, Some(&mut staging))?;

            Ok(Capturer {
                ctx,
                dup,
                mips,
                srv: srv.context("srv")?,
                staging: staging.context("staging")?,
                level,
                small_w,
                small_h,
                _device: device,
            })
        }
    }

    /// Ok(None) when the screen hasn't changed since the last call.
    /// Err means the duplication is lost and the capturer must be recreated.
    pub fn grab(&mut self) -> Result<Option<FrameStats>> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dup.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            let result = (|| -> Result<Option<FrameStats>> {
                if info.LastPresentTime == 0 {
                    return Ok(None); // only the mouse moved
                }
                let tex: ID3D11Texture2D = res.context("no frame")?.cast()?;
                self.ctx
                    .CopySubresourceRegion(&self.mips, 0, 0, 0, 0, &tex, 0, None);
                self.ctx.GenerateMips(&self.srv);
                self.ctx.CopySubresourceRegion(
                    &self.staging,
                    0,
                    0,
                    0,
                    0,
                    &self.mips,
                    self.level,
                    None,
                );
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                let len = map.RowPitch as usize * self.small_h as usize;
                let bytes = std::slice::from_raw_parts(map.pData as *const u8, len);
                let stats = stats_from_bgra(
                    bytes,
                    self.small_w as usize,
                    self.small_h as usize,
                    map.RowPitch as usize,
                );
                self.ctx.Unmap(&self.staging, 0);
                Ok(Some(stats))
            })();
            let _ = self.dup.ReleaseFrame();
            result
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn levels() {
        assert_eq!(super::pick_level(2560), 5); // 80 px
        assert_eq!(super::pick_level(1920), 4); // 120 px
        assert_eq!(super::pick_level(64), 0);
    }
}
