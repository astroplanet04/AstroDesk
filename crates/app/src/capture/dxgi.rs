//! Cattura Windows con Desktop Duplication: la GPU consegna l'immagine solo quando cambia.

use super::windows::{cursor, Canvas};
use super::{Area, Shot};
use ::windows::core::{Error, Interface, Result};
use ::windows::Win32::Foundation::HMODULE;
use ::windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use ::windows::Win32::Graphics::Direct3D11::*;
use ::windows::Win32::Graphics::Dxgi::Common::*;
use ::windows::Win32::Graphics::Dxgi::*;
use std::time::{Duration, Instant};

/// Attesa massima della prima immagine dopo l'apertura.
const FIRST_FRAME: Duration = Duration::from_millis(500);

/// Attenzione: Windows ammette una sola duplicazione per schermo in ogni processo.
pub struct DxgiGrabber {
    area: Area,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    output: IDXGIOutput1,
    /// None solo durante la riapertura.
    duplication: Option<IDXGIOutputDuplication>,
    /// Texture leggibile dalla CPU, con larghezza e altezza non ruotate.
    staging: Option<(ID3D11Texture2D, usize, usize)>,
    canvas: Canvas,
    /// Pixel coperti dal cursore, da rimettere prima del fotogramma successivo.
    under: Vec<u8>,
    under_rect: Option<Rect>,
    /// Secondo DXGI il puntatore è da disegnare? None finché non lo dice.
    pointer: Option<bool>,
}

type Rect = (usize, usize, usize, usize);

impl DxgiGrabber {
    /// None se nessuno schermo coincide con `area` o se la duplicazione non è possibile.
    pub fn new(area: Area) -> Option<Self> {
        let canvas = Canvas::new(area.w, area.h)?;
        unsafe {
            let (adapter, output) = find_output(area)?;
            let (mut device, mut context) = (None, None);
            // Il dispositivo deve stare sulla stessa scheda video dello schermo
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .ok()?;
            let device = device?;
            gpu_priority(&device);
            let duplication = Some(output.DuplicateOutput(&device).ok()?);
            let mut grabber = Self {
                area,
                device,
                context: context?,
                output,
                duplication,
                staging: None,
                canvas,
                under: Vec::new(),
                under_rect: None,
                pointer: None,
            };
            grabber.first_frame().ok()?.then_some(grabber)
        }
    }

    /// Pixel BGRA con il puntatore; se nulla è cambiato ritorna l'ultima immagine.
    /// None se lo schermo non è più accessibile: il grabber va ricreato.
    pub fn grab(&mut self) -> Option<Shot<'_>> {
        self.erase_cursor();
        // Cambio di modalità o di desktop: la vecchia duplicazione non vale più
        if self.update(0).is_err() {
            self.reopen().ok()?;
        }
        self.draw_cursor();
        Some(self.shot())
    }

    /// L'immagine dell'ultimo grab.
    pub(super) fn shot(&self) -> Shot<'_> {
        Shot { width: self.canvas.w, height: self.canvas.h, data: self.canvas.pixels() }
    }

    fn reopen(&mut self) -> Result<()> {
        // Finché quella vecchia è viva, anche se inutilizzabile, Windows ne rifiuta un'altra
        self.duplication = None;
        unsafe {
            if to_area(&self.output.GetDesc()?) != self.area {
                return Err(DXGI_ERROR_MODE_CHANGE_IN_PROGRESS.into());
            }
            self.duplication = Some(self.output.DuplicateOutput(&self.device)?);
        }
        self.pointer = None;
        if self.first_frame()? {
            Ok(())
        } else {
            Err(DXGI_ERROR_WAIT_TIMEOUT.into())
        }
    }

    /// Aspetta la prima immagine vera: i primi avvisi possono riguardare solo il mouse.
    fn first_frame(&mut self) -> Result<bool> {
        let end = Instant::now() + FIRST_FRAME;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if self.update(left.as_millis() as u32)? {
                return Ok(true);
            }
            if left.is_zero() {
                return Ok(false);
            }
        }
    }

    /// Copia l'eventuale nuova immagine; true se è arrivata.
    fn update(&mut self, timeout_ms: u32) -> Result<bool> {
        let Some(duplication) = self.duplication.clone() else { return Err(DXGI_ERROR_ACCESS_LOST.into()) };
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match duplication.AcquireNextFrame(timeout_ms, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                other => other?,
            }
            if info.LastMouseUpdateTime != 0 {
                self.pointer = Some(info.PointerPosition.Visible.as_bool());
            }
            // Senza LastPresentTime si è mosso solo il mouse
            let copied = match &resource {
                Some(r) if info.LastPresentTime != 0 => self.copy_to_staging(r).map(|_| true),
                _ => Ok(false),
            };
            drop(resource);
            // Rilascio subito: così Windows accumula i cambiamenti e il prossimo grab non aspetta
            let released = duplication.ReleaseFrame();
            let copied = copied?;
            released?;
            if copied {
                self.read_staging(duplication.GetDesc().Rotation)?;
            }
            Ok(copied)
        }
    }

    unsafe fn copy_to_staging(&mut self, resource: &IDXGIResource) -> Result<()> {
        let texture: ID3D11Texture2D = resource.cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(DXGI_ERROR_UNSUPPORTED.into());
        }
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        if !matches!(self.staging, Some((_, sw, sh)) if (sw, sh) == (w, h)) {
            desc.MipLevels = 1;
            desc.ArraySize = 1;
            desc.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            self.staging = Some((staging.ok_or_else(Error::empty)?, w, h));
        }
        if let Some((staging, ..)) = &self.staging {
            self.context.CopyResource(staging, &texture);
        }
        Ok(())
    }

    unsafe fn read_staging(&mut self, rotation: DXGI_MODE_ROTATION) -> Result<()> {
        let Some((staging, w, h)) = &self.staging else { return Ok(()) };
        let turned = rotation == DXGI_MODE_ROTATION_ROTATE90 || rotation == DXGI_MODE_ROTATION_ROTATE270;
        let size = if turned { (*h, *w) } else { (*w, *h) };
        if size != (self.canvas.w, self.canvas.h) {
            return Err(DXGI_ERROR_MODE_CHANGE_IN_PROGRESS.into());
        }
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let pitch = map.RowPitch as usize;
        let src = std::slice::from_raw_parts(map.pData as *const u8, pitch * (h - 1) + w * 4);
        copy_rotated(src, pitch, self.canvas.pixels_mut(), size, rotation);
        self.context.Unmap(staging, 0);
        Ok(())
    }

    fn draw_cursor(&mut self) {
        // "Non visibile" vuol dire nascosto, su un altro schermo o già disegnato nell'immagine
        if self.pointer == Some(false) && !super::POINTER_FALLBACK.load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let Some(c) = cursor(self.area) else { return };
        let Some(rect) = clip(c.x, c.y, c.w, c.h, self.canvas.w, self.canvas.h) else { return };
        let (x, y, w, h) = rect;
        let row = self.canvas.w * 4;
        self.under.clear();
        for line in self.canvas.pixels().chunks_exact(row).skip(y).take(h) {
            self.under.extend_from_slice(&line[x * 4..(x + w) * 4]);
        }
        self.under_rect = Some(rect);
        self.canvas.draw(&c);
    }

    fn erase_cursor(&mut self) {
        let Some((x, y, w, h)) = self.under_rect.take() else { return };
        let row = self.canvas.w * 4;
        let lines = self.canvas.pixels_mut().chunks_exact_mut(row).skip(y).take(h);
        for (line, old) in lines.zip(self.under.chunks_exact(w * 4)) {
            line[x * 4..(x + w) * 4].copy_from_slice(old);
        }
    }
}

/// Priorità alta sulla GPU, come fa Sunshine. Con un gioco che occupa la scheda video (su una
/// integrata soprattutto) la copia dello schermo aspetta il suo turno anche 100-300 ms, e il video
/// remoto scende a pochi fotogrammi al secondo proprio mentre si gioca.
fn gpu_priority(device: &ID3D11Device) {
    unsafe {
        if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
            let _ = dxgi.SetGPUThreadPriority(7);
        }
        // D3DKMTSetProcessSchedulingPriorityClass non è nelle intestazioni pubbliche: si cerca in
        // gdi32. HIGH (4) basta e non chiede privilegi; REALTIME potrebbe bloccare il sistema.
        type SetClass = unsafe extern "system" fn(isize, i32) -> i32;
        let gdi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(c"gdi32.dll".as_ptr().cast());
        if gdi.is_null() {
            return;
        }
        let name = c"D3DKMTSetProcessSchedulingPriorityClass";
        if let Some(f) = windows_sys::Win32::System::LibraryLoader::GetProcAddress(gdi, name.as_ptr().cast())
        {
            let set: SetClass = std::mem::transmute(f);
            set(windows_sys::Win32::System::Threading::GetCurrentProcess() as isize, 4);
        }
    }
}

fn to_area(desc: &DXGI_OUTPUT_DESC) -> Area {
    let r = desc.DesktopCoordinates;
    Area { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
}

unsafe fn find_output(area: Area) -> Option<(IDXGIAdapter1, IDXGIOutput1)> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
    for a in 0.. {
        let adapter = factory.EnumAdapters1(a).ok()?;
        for o in 0.. {
            let Ok(output) = adapter.EnumOutputs(o) else { break };
            let Ok(desc) = output.GetDesc() else { continue };
            if desc.AttachedToDesktop.as_bool() && to_area(&desc) == area {
                return Some((adapter, output.cast().ok()?));
            }
        }
    }
    None
}

/// Parte visibile di un rettangolo dentro un'immagine `w` x `h`.
fn clip(x: i32, y: i32, rw: i32, rh: i32, w: usize, h: usize) -> Option<Rect> {
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = ((x + rw).min(w as i32), (y + rh).min(h as i32));
    (x1 > x0 && y1 > y0).then_some((x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize))
}

/// Copia la texture raddrizzandola: con lo schermo girato DXGI la dà nel verso del pannello.
fn copy_rotated(
    src: &[u8],
    pitch: usize,
    dst: &mut [u8],
    (w, h): (usize, usize),
    rotation: DXGI_MODE_ROTATION,
) {
    let source = |x: usize, y: usize| match rotation {
        DXGI_MODE_ROTATION_ROTATE90 => (y, w - 1 - x),
        DXGI_MODE_ROTATION_ROTATE180 => (w - 1 - x, h - 1 - y),
        _ => (h - 1 - y, x),
    };
    let straight = !matches!(
        rotation,
        DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE180 | DXGI_MODE_ROTATION_ROTATE270
    );
    for (y, line) in dst.chunks_exact_mut(w * 4).enumerate() {
        if straight {
            line.copy_from_slice(&src[y * pitch..y * pitch + w * 4]);
            continue;
        }
        for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (sx, sy) = source(x, y);
            let s = sy * pitch + sx * 4;
            px.copy_from_slice(&src[s..s + 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::windows::GdiGrabber;
    use super::*;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    #[test]
    fn raddrizza_lo_schermo_girato() {
        // Pannello 3x2 con righe allungate a 16 byte: 0 1 2 / 3 4 5
        let mut src = [0u8; 32];
        for (i, at) in [0, 4, 8, 16, 20, 24].into_iter().enumerate() {
            src[at] = i as u8;
        }
        let run = |size: (usize, usize), rotation| {
            let mut dst = [9u8; 24];
            copy_rotated(&src, 16, &mut dst, size, rotation);
            dst.chunks(4).map(|p| p[0]).collect::<Vec<_>>()
        };
        assert_eq!(run((3, 2), DXGI_MODE_ROTATION_IDENTITY), [0, 1, 2, 3, 4, 5]);
        assert_eq!(run((2, 3), DXGI_MODE_ROTATION_ROTATE90), [3, 0, 4, 1, 5, 2]);
        assert_eq!(run((3, 2), DXGI_MODE_ROTATION_ROTATE180), [5, 4, 3, 2, 1, 0]);
        assert_eq!(run((2, 3), DXGI_MODE_ROTATION_ROTATE270), [2, 5, 1, 4, 0, 3]);
    }

    #[test]
    fn ritaglia_il_cursore_ai_bordi() {
        assert_eq!(clip(-5, 90, 32, 32, 200, 100), Some((0, 90, 27, 10)));
        assert_eq!(clip(200, 0, 32, 32, 200, 100), None);
        assert_eq!(clip(-32, 0, 32, 32, 200, 100), None);
    }

    /// Finestrella sempre in primo piano che cambia colore, per avere fotogrammi nuovi.
    struct Patch(HWND);
    const SIDE: i32 = 200;

    impl Patch {
        fn new(area: Area) -> Self {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let style = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let null = std::ptr::null_mut();
            unsafe {
                let hwnd = CreateWindowExW(
                    style,
                    class.as_ptr(),
                    class.as_ptr(),
                    WS_POPUP,
                    area.x + 40,
                    area.y + 40,
                    SIDE,
                    SIDE,
                    null,
                    null,
                    null,
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null());
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                Self(hwnd)
            }
        }

        fn paint(&self, color: u32) {
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, self.0, 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                let dc = GetDC(self.0);
                let brush = CreateSolidBrush(color);
                FillRect(dc, &RECT { left: 0, top: 0, right: SIDE, bottom: SIDE }, brush);
                DeleteObject(brush);
                ReleaseDC(self.0, dc);
                GdiFlush();
            }
        }
    }

    impl Drop for Patch {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }

    /// Pixel B, G, R al centro della finestrella.
    fn center(shot: &Shot) -> [u8; 3] {
        let i = ((40 + SIDE as usize / 2) * shot.width + 40 + SIDE as usize / 2) * 4;
        [shot.data[i], shot.data[i + 1], shot.data[i + 2]]
    }

    #[test]
    #[ignore = "serve uno schermo vero"]
    fn sessanta_fotogrammi_dxgi_e_gdi() {
        super::super::dpi_aware();
        let area = super::super::monitors()[0];
        let patch = Patch::new(area);
        let mut dxgi = DxgiGrabber::new(area).expect("DXGI non disponibile");
        let mut gdi = GdiGrabber::new(area).unwrap();
        // (tempi, fotogrammi col colore giusto)
        let measure = |grab: &mut dyn FnMut() -> Option<[u8; 3]>| {
            let (mut times, mut fresh) = (Vec::new(), 0);
            for n in 0..60u32 {
                let c = [(n * 4) as u8, 255 - (n * 4) as u8, 77];
                patch.paint(u32::from_be_bytes([0, c[0], c[1], c[2]]));
                std::thread::sleep(Duration::from_millis(50));
                let start = Instant::now();
                let got = grab().expect("cattura fallita");
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                fresh += (got == c) as u32;
            }
            times.sort_by(f64::total_cmp);
            (times.iter().sum::<f64>() / 60.0, times[30], times[56], fresh)
        };
        let d = measure(&mut || dxgi.grab().map(|s| center(&s)));
        let g = measure(&mut || gdi.grab().map(|s| center(&s)));
        println!("{}x{}: media, mediana, p95 in ms, fotogrammi giusti", area.w, area.h);
        println!("DXGI in movimento {d:.2?}\nGDI  in movimento {g:.2?}");
        assert!(d.3 >= 57 && g.3 >= 57);

        let start = Instant::now();
        for _ in 0..60 {
            dxgi.grab().unwrap();
        }
        println!("DXGI senza pause {:.2} ms", start.elapsed().as_secs_f64() * 1000.0 / 60.0);

        // Le due catture devono mostrare la stessa immagine, cursore compreso
        std::thread::sleep(Duration::from_millis(100));
        let (a, b) = (dxgi.grab().unwrap(), gdi.grab().unwrap());
        let pairs = a.data.as_chunks::<4>().0.iter().zip(b.data.as_chunks::<4>().0);
        let different = pairs.filter(|(a, b)| a[..3] != b[..3]).count();
        println!("pixel diversi tra DXGI e GDI: {different} su {}", a.width * a.height);
        assert!(different < a.width * a.height / 20);
        println!("cursore disegnato in {:?}, puntatore {:?}", dxgi.under_rect, dxgi.pointer);
    }

    #[test]
    #[ignore = "serve uno schermo vero"]
    fn grabber_sostituito_e_riaperto() {
        super::super::dpi_aware();
        let area = super::super::monitors()[0];
        let first = DxgiGrabber::new(area).unwrap();
        println!("seconda duplicazione nello stesso processo: {}", DxgiGrabber::new(area).is_some());
        drop(first);
        // Come fa host.rs: il nuovo nasce mentre il vecchio è ancora aperto
        let mut grabber = super::super::Grabber::new(area);
        for _ in 0..3 {
            let g = grabber.as_mut().unwrap();
            assert!(g.grab().is_some());
            assert!(g.uses_dxgi());
            grabber = super::super::Grabber::new(area);
        }
        drop(grabber);

        let mut d = DxgiGrabber::new(area).unwrap();
        let start = Instant::now();
        for _ in 0..10 {
            d.reopen().unwrap();
            assert!(d.grab().is_some());
        }
        println!("riapertura: {:.1} ms", start.elapsed().as_secs_f64() * 100.0);
        drop(d);

        // Due sessioni insieme: la seconda usa GDI e passa a DXGI quando la prima finisce
        let (mut a, mut b) =
            (super::super::Grabber::new(area).unwrap(), super::super::Grabber::new(area).unwrap());
        assert!(a.grab().is_some() && b.grab().is_some());
        assert!(a.uses_dxgi() && !b.uses_dxgi());
        drop(a);
        std::thread::sleep(Duration::from_millis(2100));
        assert!(b.grab().is_some() && b.uses_dxgi());

        // Nessun oggetto GDI perso, né a ogni fotogramma né a ogni apertura
        let count = || unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        let before = count();
        for _ in 0..500 {
            b.grab().unwrap();
        }
        for _ in 0..5 {
            b = super::super::Grabber::new(area).unwrap();
            b.grab().unwrap();
        }
        println!("oggetti GDI: {before} prima, {} dopo", count());
        assert!(count() <= before + 2);
        drop(b);
        assert!(DxgiGrabber::new(Area { x: 12345, ..area }).is_none());
        assert!(DxgiGrabber::new(Area { w: 0, h: 0, ..area }).is_none());
    }
}
