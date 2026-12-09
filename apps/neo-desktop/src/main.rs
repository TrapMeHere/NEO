//! NEO desktop application entry point.
//!
//! This file only does three things: initialize logging, build the eframe window options, and create [`NeoApp`].
//! All business logic lives in `crates/*`; this file stays "thin" (one of ADR-0001's verification points).

// Windows release builds use the GUI subsystem: double-clicking the exe no longer pops up a black console window.
// Debug builds keep the console subsystem so tracing logs can be read directly.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod map_callback;
mod sidecar;

use app::NeoApp;

/// File log writer (NEO_PERF_LOG is used for performance profiling; avoids relying on shell redirection).
struct FileWriter(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Keep writing logs even if the lock is poisoned, instead of letting a single log call panic the whole process.
        let mut guard = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.write_all(buf)?;
        guard.flush()?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        let mut guard = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.flush()
    }
}

fn main() -> eframe::Result {
    // Write a diagnosable file on any panic (release has no console).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = std::env::temp_dir().join("NEO").join("neo-panic.txt");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, format!("{info}\n"));
        default_hook(info);
    }));

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("neo=info,warn"));
    if let Ok(path) = std::env::var("NEO_PERF_LOG") {
        if let Some(parent) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::File::create(&path) {
            Ok(file) => {
                let file = std::sync::Arc::new(std::sync::Mutex::new(file));
                let shared = file.clone();
                tracing_subscriber::fmt()
                    .with_env_filter(filter)
                    .with_writer(move || FileWriter(shared.clone()))
                    .init();
            }
            Err(_) => {
                tracing_subscriber::fmt().with_env_filter(filter).init();
            }
        }
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }

    // English is the default UI language. A saved choice wins over the OS locale unless
    // `NEO_LANG` forces a language.
    let language = if std::env::var_os("NEO_LANG").is_some() {
        app::locale::startup_language()
    } else {
        app::saved_language().unwrap_or_else(app::locale::startup_language)
    };
    neo_i18n::set_language(language);

    // Window/taskbar icon (the exe file icon is embedded by build.rs from assets/neo.ico).
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1600.0, 1000.0])
        .with_min_inner_size([960.0, 600.0])
        .with_title(neo_i18n::t("app.window_title"));
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        // MSAA on the wgpu side: 0 = off. Must match `MapGpu`'s sample_count (see map_callback).
        multisampling: 0,
        wgpu_options: desktop_wgpu_options(),
        ..Default::default()
    };

    let result = eframe::run_native(
        "NEO",
        options,
        Box::new(|cc| {
            let app = NeoApp::new(cc)
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::from(e.to_string()) })?;
            Ok(Box::new(app))
        }),
    );
    // Release uses the GUI subsystem (no console); on startup failure fall back to a dialog + error file so a double-click doesn't silently do nothing.
    if let Err(err) = &result {
        let message = neo_i18n::tf("app.start_failed", &[("err", &err.to_string())]);
        let path = std::env::temp_dir().join("NEO").join("neo-startup-error.txt");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, &message);
        rfd::MessageDialog::new()
            .set_title(neo_i18n::t("app.start_failed_title"))
            .set_description(&message)
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
    result
}

/// Window GPU setup for an idle editor, not a benchmark.
///
/// eframe's default forces the discrete GPU and asks wgpu to reserve memory for
/// throughput. On an empty map that shows up as a few hundred megabytes, and on
/// AMD the D3D12/Vulkan driver then busy-spins one core ("Very high" power).
/// `WGPU_POWER_PREF=high`, `WGPU_BACKEND`, and `WGPU_VALIDATION=1` still opt back in.
fn desktop_wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut options = eframe::egui_wgpu::WgpuConfiguration::default();
    let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create) = options.wgpu_setup else {
        return options;
    };
    if std::env::var_os("WGPU_POWER_PREF").is_none() {
        create.power_preference = eframe::wgpu::PowerPreference::LowPower;
    }
    // AMD's D3D12 and Vulkan drivers spawn a worker that busy-polls one core
    // for as long as a swapchain sits idle (amdxc64.dll / amdvlk64.dll). Native
    // OpenGL does not. NVIDIA and Intel stay on DX12. `WGPU_BACKEND` still wins.
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        create.instance_descriptor.backends = if windows_gpu_is_amd() {
            eframe::wgpu::Backends::GL
        } else {
            eframe::wgpu::Backends::DX12
        };
    }
    // Debug builds otherwise turn validation on via `from_build_config()`, which
    // checks every command buffer and keeps the GPU awake for the whole launch.
    create.instance_descriptor.flags = eframe::wgpu::InstanceFlags::empty().with_env();
    let previous = std::sync::Arc::clone(&create.device_descriptor);
    create.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut descriptor = previous(adapter);
        descriptor.memory_hints = eframe::wgpu::MemoryHints::MemoryUsage;
        descriptor
    });
    options
}

/// True when every live hardware adapter is AMD.
///
/// Software and remote-display adapters are skipped. A failure returns false
/// and the app stays on DX12.
#[cfg(windows)]
fn windows_gpu_is_amd() -> bool {
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    // IDXGIFactory1
    const IID_FACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };
    const AMD: u32 = 0x1002;
    const NVIDIA: u32 = 0x10DE;
    const INTEL: u32 = 0x8086;
    const SOFTWARE: u32 = 2;

    #[link(name = "dxgi")]
    unsafe extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, factory: *mut *mut core::ffi::c_void) -> i32;
    }

    // SAFETY: COM pointers below come from DXGI and are released. `GetDesc1` writes
    // a single `DXGI_ADAPTER_DESC1`; only VendorId (byte 256) and Flags are read.
    unsafe {
        let mut factory = std::ptr::null_mut();
        if CreateDXGIFactory1(&IID_FACTORY1, &mut factory) < 0 || factory.is_null() {
            return false;
        }
        let vtable = *(factory as *mut *mut *mut core::ffi::c_void);
        type EnumAdapters1 =
            unsafe extern "system" fn(*mut core::ffi::c_void, u32, *mut *mut core::ffi::c_void) -> i32;
        type GetDesc1 = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u8) -> i32;
        type Release = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
        let enum_adapters1: EnumAdapters1 = std::mem::transmute(*vtable.add(12));
        let release: Release = std::mem::transmute(*vtable.add(2));

        let mut saw_amd = false;
        let mut saw_other = false;
        let mut index = 0u32;
        loop {
            let mut adapter = std::ptr::null_mut();
            let hr = enum_adapters1(factory, index, &mut adapter);
            if hr < 0 || adapter.is_null() {
                break;
            }
            index += 1;
            let adapter_vtable = *(adapter as *mut *mut *mut core::ffi::c_void);
            let get_desc1: GetDesc1 = std::mem::transmute(*adapter_vtable.add(10));
            let adapter_release: Release = std::mem::transmute(*adapter_vtable.add(2));
            let mut desc = [0u8; 312];
            if get_desc1(adapter, desc.as_mut_ptr()) >= 0 {
                let vendor = u32::from_le_bytes(desc[256..260].try_into().unwrap_or([0; 4]));
                let flags = u32::from_le_bytes(desc[304..308].try_into().unwrap_or([0; 4]));
                let name = String::from_utf16_lossy(
                    &desc[..256]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .take_while(|unit| *unit != 0)
                        .collect::<Vec<_>>(),
                )
                .to_lowercase();
                let remote = name.contains("oray") || name.contains("indirect") || name.contains("virtual");
                if flags & SOFTWARE == 0 && !remote {
                    if vendor == AMD || name.contains("radeon") {
                        saw_amd = true;
                    } else if vendor == NVIDIA || vendor == INTEL || !name.is_empty() {
                        saw_other = true;
                    }
                }
            }
            adapter_release(adapter);
        }
        release(factory);
        saw_amd && !saw_other
    }
}

/// Decode the window icon from the built-in PNG.
fn load_window_icon() -> Option<egui::IconData> {
    let image = match image::load_from_memory(include_bytes!("../../../assets/neo-icon.png")) {
        Ok(image) => image.to_rgba8(),
        Err(err) => {
            tracing::warn!(error = %err, "窗口图标解码失败，改用默认图标");
            return None;
        }
    };
    let (width, height) = image.dimensions();
    Some(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}
