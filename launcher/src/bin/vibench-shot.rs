//! vibench-shot: a screenshot of a process's window, as PNG.
//!
//! Used by vi-bench's engine for the PortWatch report screenshot (one still at 4K with the runner's
//! fps overlay). Windows.Graphics.Capture takes the window alone, so notifications and other windows on
//! top aren't in the picture. Where that fails (old Windows), DXGI desktop duplication of the window's
//! monitor, cut to the window. The report run is SDR; on an HDR desktop Windows shows it at the "SDR
//! content brightness", which is taken out again, so the picture is the same as on an SDR desktop.
//!
//!   vibench-shot --process vodka.exe --out shot.png
//!   vibench-shot --pid 1234 --out shot.png
//!
//! Prints one JSON line: {"ok": true, "path", "width", "height", "source": "window" or "monitor", "hdr"} or {"ok": false, "error"}.
//! Exit code 0 on success, 1 on failure.

#![cfg(windows)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC, IDXGIAdapter, IDXGIDevice,
    IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5, IDXGIOutput6, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, WindowFromPoint,
};
use windows::core::{BOOL, Interface, factory};

type Picture = (u32, u32, Vec<u8>);

/// How long the window alone gets to give a picture that isn't black; some games' windows give one black frame
/// and then none. Short: the scene hides its checklist for 3 s only, and the monitor's turn comes after this.
const WINDOW_WAIT: Duration = Duration::from_secs(1);

/// Nothing but black, apart from small things such as an overlay's text: under 1 % of the pixels above 16.
fn is_black(rgb: &[u8]) -> bool {
    let lit = rgb.as_chunks::<3>().0.iter().filter(|p| p.iter().any(|&c| c > 16)).count();
    lit * 100 < rgb.len() / 3
}

fn main() {
    let result = run();
    match result {
        Ok(v) => {
            println!("{v}");
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "ok": false, "error": e }));
            std::process::exit(1);
        }
    }
}

struct Args {
    pid: Option<u32>,
    process: Option<String>,
    out: PathBuf,
    timeout: Duration,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args { pid: None, process: None, out: PathBuf::from("shot.png"), timeout: Duration::from_secs(5) };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{k} needs a value"));
        match k.as_str() {
            "--pid" => a.pid = Some(val()?.parse().map_err(|_| "--pid: not a number".to_string())?),
            "--process" => a.process = Some(val()?),
            "--out" => a.out = PathBuf::from(val()?),
            "--timeout" => {
                a.timeout = Duration::from_secs_f64(val()?.parse().map_err(|_| "--timeout: not a number".to_string())?)
            }
            "-h" | "--help" => return Err("usage: vibench-shot (--pid N | --process NAME.exe) --out FILE.png".into()),
            _ => return Err(format!("unknown argument {k}")),
        }
    }
    if a.pid.is_none() && a.process.is_none() {
        return Err("give --pid or --process".into());
    }
    Ok(a)
}

fn run() -> Result<serde_json::Value, String> {
    let a = parse_args()?;
    // window sizes in real pixels, whatever the display's scaling
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let pids = match (a.pid, &a.process) {
        (Some(p), _) => vec![p],
        (None, Some(name)) => pids_by_name(name),
        _ => vec![],
    };
    if pids.is_empty() {
        return Err(format!("no process {}", a.process.as_deref().unwrap_or("?")));
    }
    let hwnd = largest_window(&pids).ok_or("the process has no visible window")?;
    let gpu = Gpu::of(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })?;
    let (source, why, (w, h, rgb)) = match unsafe { gpu.window(hwnd, a.timeout.min(WINDOW_WAIT)) } {
        Ok(p) => ("window", None, p),
        Err(e) => ("monitor", Some(e), unsafe { gpu.monitor(hwnd, a.timeout)? }),
    };
    if is_black(&rgb) {
        return Err(format!("the {source}'s picture is black{}", why.map(|e| format!(" (window: {e})")).unwrap_or_default()));
    }
    write_png(&a.out, w, h, &rgb)?;
    Ok(serde_json::json!({ "ok": true, "path": a.out.display().to_string(), "width": w, "height": h,
                           "source": source, "window_failed": why, "hdr": gpu.white.is_some() }))
}

fn pids_by_name(name: &str) -> Vec<u32> {
    let mut out = vec![];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let exe = String::from_utf16_lossy(&e.szExeFile[..len]);
            if exe.eq_ignore_ascii_case(name) {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

struct Search {
    pids: Vec<u32>,
    best: Option<(HWND, i64)>,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let s = unsafe { &mut *(lp.0 as *mut Search) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if s.pids.contains(&pid) && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok() {
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if s.best.is_none_or(|(_, a)| area > a) {
                s.best = Some((hwnd, area));
            }
        }
    }
    TRUE
}

fn largest_window(pids: &[u32]) -> Option<HWND> {
    let mut s = Search { pids: pids.to_vec(), best: None };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut s as *mut Search as isize));
    }
    s.best.map(|(h, _)| h)
}

/// Whether another program's window lies over the inside of this one, looked up at a grid of points: the
/// monitor's picture would show it, and report pictures are made public.
fn covered(hwnd: HWND) -> bool {
    const N: i32 = 40;
    unsafe {
        let (mut r, mut p, mut own) = (RECT::default(), POINT::default(), 0u32);
        GetWindowThreadProcessId(hwnd, Some(&mut own));
        let _ = GetClientRect(hwnd, &mut r);
        let _ = ClientToScreen(hwnd, &mut p);
        (0..N * N).any(|i| {
            let at = POINT { x: p.x + r.right * (2 * (i % N) + 1) / (2 * N), y: p.y + r.bottom * (2 * (i / N) + 1) / (2 * N) };
            let mut pid = 0u32;
            GetWindowThreadProcessId(WindowFromPoint(at), Some(&mut pid));
            pid != own
        })
    }
}

/// The output (adapter and DXGI output) that shows `monitor`.
unsafe fn output_for(monitor: HMONITOR) -> Result<(IDXGIAdapter, IDXGIOutput), String> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
    let mut i = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(i) } {
        let mut j = 0;
        while let Ok(output) = unsafe { adapter.EnumOutputs(j) } {
            if let Ok(d) = unsafe { output.GetDesc() }
                && d.Monitor == monitor {
                    return Ok((adapter.cast().map_err(|e| e.to_string())?, output));
                }
            j += 1;
        }
        i += 1;
    }
    Err("no DXGI output shows the game's monitor".into())
}

/// The GPU and output that show the game.
struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output: IDXGIOutput,
    desc: DXGI_OUTPUT_DESC,
    /// On an HDR desktop: how bright SDR white is, as a multiple of 80 nits (1.0 in the captured picture).
    white: Option<f32>,
}

impl Gpu {
    fn of(monitor: HMONITOR) -> Result<Gpu, String> {
        unsafe {
            let (adapter, output) = output_for(monitor)?;
            let (mut device, mut ctx) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
            let desc = output.GetDesc().map_err(|e| format!("GetDesc: {e}"))?;
            let hdr = output
                .cast::<IDXGIOutput6>()
                .and_then(|o| o.GetDesc1())
                .is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
            Ok(Gpu {
                device: device.ok_or("no D3D11 device")?,
                ctx: ctx.ok_or("no D3D11 context")?,
                output,
                desc,
                white: hdr.then(|| sdr_white(&desc.DeviceName).unwrap_or(2.5)),   // 2.5 = 200 nits, Windows' usual value
            })
        }
    }

    /// The window alone, without anything on top of it.
    unsafe fn window(&self, hwnd: HWND, timeout: Duration) -> Result<Picture, String> {
        let err = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
                return Err("window capture isn't supported on this Windows".into());
            }
            let dxgi: IDXGIDevice = self.device.cast().map_err(err("IDXGIDevice"))?;
            let device: IDirect3DDevice =
                CreateDirect3D11DeviceFromDXGIDevice(&dxgi).and_then(|d| d.cast()).map_err(err("IDirect3DDevice"))?;
            let item: GraphicsCaptureItem = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                .and_then(|f| f.CreateForWindow(hwnd))
                .map_err(err("CreateForWindow"))?;
            let format = if self.white.is_some() { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 1, item.Size().map_err(err("Size"))?)
                .map_err(err("frame pool"))?;
            let session = pool.CreateCaptureSession(&item).map_err(err("CreateCaptureSession"))?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false); // the yellow frame; Windows 10 always draws it
            session.StartCapture().map_err(err("StartCapture"))?;
            let t0 = Instant::now();
            let mut black = false;
            let got = loop {
                // an error here means: no frame yet
                if let Ok(frame) = pool.TryGetNextFrame() {
                    let size = frame.ContentSize().map_err(err("ContentSize"))?;
                    let tex: ID3D11Texture2D = frame
                        .Surface()
                        .and_then(|s| s.cast::<IDirect3DDxgiInterfaceAccess>())
                        .and_then(|a| a.GetInterface())
                        .map_err(err("frame texture"))?;
                    let got = self.read(&tex, (0, 0, size.Width.max(0) as u32, size.Height.max(0) as u32));
                    let _ = frame.Close(); // the pool holds one frame: the next comes only when this one is given back
                    if !got.as_ref().is_ok_and(|p| is_black(&p.2)) {
                        break got;
                    }
                    black = true;
                }
                if t0.elapsed() > timeout {
                    break Err(if black { "the window's picture is black" } else { "no picture of the window in time" }.into());
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            let _ = session.Close();
            let _ = pool.Close();
            got
        }
    }

    /// What the monitor shows, cut to the window's inside.
    unsafe fn monitor(&self, hwnd: HWND, timeout: Duration) -> Result<Picture, String> {
        let part = unsafe {
            let (mut r, mut p) = (RECT::default(), POINT::default());
            let _ = GetClientRect(hwnd, &mut r);
            let _ = ClientToScreen(hwnd, &mut p);
            let m = self.desc.DesktopCoordinates;
            let (x0, y0) = ((p.x - m.left).max(0), (p.y - m.top).max(0));
            let (x1, y1) = (p.x - m.left + r.right, p.y - m.top + r.bottom);
            (x0 as u32, y0 as u32, x1.max(x0) as u32, y1.max(y0) as u32)
        };
        if covered(hwnd) {
            return Err("another window lies on top of the game".into());
        }
        // On an HDR desktop in its own format, so that `read` can take the brightness out; DuplicateOutput gives 8 bit.
        let hdr = self.white.and_then(|_| {
            let output5: IDXGIOutput5 = self.output.cast().ok()?;
            unsafe { output5.DuplicateOutput1(&self.device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]) }.ok()
        });
        let dup = match hdr {
            Some(d) => d,
            None => {
                let output1: IDXGIOutput1 = self.output.cast().map_err(|e| format!("IDXGIOutput1: {e}"))?;
                unsafe { output1.DuplicateOutput(&self.device) }.map_err(|e| format!("DuplicateOutput: {e}"))?
            }
        };
        // The first acquired frame can be empty (no desktop image yet): take one with a present in it.
        let t0 = Instant::now();
        loop {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match unsafe { dup.AcquireNextFrame(500, &mut info, &mut res) } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if t0.elapsed() > timeout {
                        return Err("no new frame on the game's monitor in time".into());
                    }
                    continue;
                }
                Err(e) => return Err(format!("AcquireNextFrame: {e}")),
            }
            let got = if info.LastPresentTime == 0 && t0.elapsed() < timeout {
                None
            } else {
                Some(
                    res.ok_or_else(|| "no desktop resource".to_string())
                        .and_then(|r| r.cast::<ID3D11Texture2D>().map_err(|e| e.to_string()))
                        .and_then(|tex| unsafe { self.read(&tex, part) }),
                )
            };
            let _ = unsafe { dup.ReleaseFrame() };
            if let Some(p) = got {
                if covered(hwnd) {
                    return Err("another window came up on top of the game".into());
                }
                return p;
            }
        }
    }

    /// The part (left, top, right, bottom) of a captured texture as tightly packed RGB.
    unsafe fn read(&self, tex: &ID3D11Texture2D, part: (u32, u32, u32, u32)) -> Result<Picture, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        let float = desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if !float && desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM && desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM_SRGB {
            return Err(format!("unexpected picture format {:?}", desc.Format));
        }
        let (x0, y0, x1, y1) = (part.0, part.1, part.2.min(desc.Width), part.3.min(desc.Height));
        if x1 <= x0 || y1 <= y0 {
            return Err("the window isn't on the screen".into());
        }
        let sdesc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            MipLevels: 1,
            ArraySize: 1,
            ..desc
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe { self.device.CreateTexture2D(&sdesc, None, Some(&mut staging)) }.map_err(|e| format!("CreateTexture2D: {e}"))?;
        let staging = staging.ok_or("no staging texture")?;
        unsafe { self.ctx.CopyResource(&staging, tex) };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe { self.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)) }.map_err(|e| format!("Map: {e}"))?;
        let (w, h, px) = (x1 - x0, y1 - y0, if float { 8 } else { 4 });
        let table = if float { half_to_srgb(self.white.unwrap_or(1.0)) } else { vec![] };
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for y in y0..y1 {
            let row = unsafe {
                let start = (map.pData as *const u8).add(y as usize * map.RowPitch as usize + x0 as usize * px);
                std::slice::from_raw_parts(start, w as usize * px)
            };
            if float {
                for p in row.as_chunks::<8>().0 {
                    rgb.extend([0, 2, 4].map(|i| table[u16::from_le_bytes([p[i], p[i + 1]]) as usize]));
                }
            } else {
                for p in row.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&[p[2], p[1], p[0]]);
                }
            }
        }
        unsafe { self.ctx.Unmap(&staging, 0) };
        Ok((w, h, rgb))
    }
}

/// How bright Windows shows SDR white on the HDR monitor with this device name, as a multiple of 80 nits.
fn sdr_white(device: &[u16; 32]) -> Option<f32> {
    unsafe {
        let (mut np, mut nm) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).ok().ok()?;
        for p in &paths[..np as usize] {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut name.header) != 0 || &name.viewGdiDeviceName != device {
                continue;
            }
            let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0 {
                return Some(level.SDRWhiteLevel as f32 / 1000.0);
            }
        }
        None
    }
}

/// A half float's value (IEEE 754 binary16).
fn half(bits: u16) -> f32 {
    let (sign, exp, man) = (if bits >> 15 == 1 { -1.0 } else { 1.0 }, (bits >> 10) & 31, (bits & 1023) as f32);
    sign * match exp {
        0 => man * 2f32.powi(-24),
        31 => if man == 0.0 { f32::INFINITY } else { 0.0 },
        e => (1.0 + man / 1024.0) * 2f32.powi(e as i32 - 15),
    }
}

/// For every half float, the 8-bit sRGB value of that linear light when SDR white is at `white`.
fn half_to_srgb(white: f32) -> Vec<u8> {
    (0..=u16::MAX)
        .map(|b| {
            let x = (half(b) / white).clamp(0.0, 1.0);
            let s = if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
            (s * 255.0).round() as u8
        })
        .collect()
}

fn write_png(path: &std::path::Path, w: u32, h: u32, rgb: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgb).map_err(|e| e.to_string())?;
    wr.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats() {
        for (bits, v) in [(0x0000, 0.0), (0x3C00, 1.0), (0xC000, -2.0), (0x3800, 0.5), (0x4100, 2.5), (0x0400, 6.1035156e-5), (0x0001, 5.9604645e-8)] {
            assert_eq!(half(bits), v, "{bits:#x}");
        }
    }

    #[test]
    fn black_pictures() {
        let mut p = vec![0u8; 3 * 1000];
        assert!(is_black(&p));
        p[..3 * 9].fill(255); // an overlay's text
        assert!(is_black(&p));
        p[..3 * 20].fill(40); // a dark scene
        assert!(!is_black(&p));
    }

    #[test]
    fn sdr_white_becomes_white_again() {
        let t = half_to_srgb(2.5);
        assert_eq!((t[0x0000], t[0x4100], t[0x7C00], t[0xC000]), (0, 255, 255, 0)); // black, SDR white, infinity, negative
        assert_eq!(half_to_srgb(1.0)[0x3800], 188); // half the light
    }
}
