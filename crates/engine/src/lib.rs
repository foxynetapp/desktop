//! Safe wrapper over the Go engine library (`foxy-engine.dll` / `libfoxy-engine.so`: Xray-core, sing-box,
//! amneziawg-go). Used by foxy-service (tunnels) and foxy-probe (latency tests).

pub mod wg;

use std::{
    ffi::{CStr, CString, c_char},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow};
use libloading::{Library, Symbol};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Xray = 1,
    SingBox = 2,
}

#[cfg(windows)]
pub const DLL_NAME: &str = "foxy-engine.dll";
#[cfg(not(windows))]
pub const DLL_NAME: &str = "libfoxy-engine.so";

type StartFn = unsafe extern "C" fn(i32, *const c_char, i32) -> i64;
type StopFn = unsafe extern "C" fn(i64) -> i32;
type AwgStartFn = unsafe extern "C" fn(*const c_char, *const c_char, i32, i32) -> i64;
type AwgHandshakenFn = unsafe extern "C" fn(i64) -> i32;
type BatchFn = unsafe extern "C" fn(i32, *const c_char, i32, *const c_char, *const c_char, i32, i32, i32, *const c_char) -> i64;
type NextFn = unsafe extern "C" fn(i64, i32) -> *mut c_char;
type CancelFn = unsafe extern "C" fn(i64);
type AwgMeasureFn = unsafe extern "C" fn(*const c_char, i32, *const c_char, *const c_char, i32, *const c_char, i32, i32) -> i64;
type ProbeFn = unsafe extern "C" fn(i64, *const c_char, *const c_char, i32) -> i64;
type LastErrorFn = unsafe extern "C" fn() -> *mut c_char;
type SstpStartFn = unsafe extern "C" fn(*const c_char, *const c_char) -> i64;
type PppInfoFn = unsafe extern "C" fn(i64) -> *mut c_char;
type FreeFn = unsafe extern "C" fn(*mut c_char);

/// The loaded DLL. Cheap to clone; instances keep it alive.
#[derive(Clone)]
pub struct Engine(Arc<Library>);

/// A running engine instance; stopped on drop.
pub struct Instance {
    engine: Engine,
    handle: i64,
}

/// The DLL next to the current executable. Never searched by bare name (DLL planting in a SYSTEM service).
pub fn default_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(exe.parent().context("exe has no parent")?.join(DLL_NAME))
}

impl Engine {
    pub fn load(path: &Path) -> Result<Self> {
        anyhow::ensure!(path.is_absolute(), "engine DLL path must be absolute");
        // Dependencies resolve only from the DLL's own folder and System32, never the PATH or the
        // current directory (DLL planting in a SYSTEM service).
        #[cfg(windows)]
        // SAFETY: our own DLL; its init has no preconditions.
        let lib: Library = unsafe {
            const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
            const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
            libloading::os::windows::Library::load_with_flags(path, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
        }
        .with_context(|| format!("load {}", path.display()))?
        .into();
        #[cfg(not(windows))]
        // SAFETY: as above.
        let lib = unsafe { Library::new(path) }.with_context(|| format!("load {}", path.display()))?;
        Ok(Engine(Arc::new(lib)))
    }

    fn sym<T>(&self, name: &[u8]) -> Result<Symbol<'_, T>> {
        // SAFETY: the signatures above match engines/dll/main.go.
        unsafe { self.0.get(name) }.map_err(|e| anyhow!("missing export: {e}"))
    }

    fn last_error(&self) -> String {
        let (Ok(last), Ok(free)) = (self.sym::<LastErrorFn>(b"engine_last_error"), self.sym::<FreeFn>(b"engine_free")) else {
            return "engine error".into();
        };
        // SAFETY: last returns a malloc'd C string that we free with free.
        unsafe {
            let p = last();
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            free(p);
            s
        }
    }

    pub fn start(&self, kind: Kind, config: &[u8]) -> Result<Instance> {
        let start = self.sym::<StartFn>(b"engine_start")?;
        // SAFETY: pointer + length of a live slice.
        let h = unsafe { start(kind as i32, config.as_ptr().cast(), config.len().try_into()?) };
        if h < 0 {
            return Err(anyhow!("{kind:?} start failed: {}", self.last_error()));
        }
        Ok(Instance { engine: self.clone(), handle: h })
    }

    /// AmneziaWG (amneziawg-go) on a new adapter `name` (Wintun on Windows, a TUN device on Linux), configured with
    /// UAPI text. Stopped (and the adapter removed) when the returned instance drops.
    pub fn awg_start(&self, name: &str, uapi: &str, mtu: u32) -> Result<Instance> {
        let start = self.sym::<AwgStartFn>(b"engine_awg_start")?;
        let name = CString::new(name)?;
        // SAFETY: NUL-terminated name; pointer + length of a live string.
        let h = unsafe { start(name.as_ptr(), uapi.as_ptr().cast(), uapi.len().try_into()?, mtu.try_into()?) };
        if h < 0 {
            return Err(anyhow!("AmneziaWG start failed: {}", self.last_error()));
        }
        Ok(Instance { engine: self.clone(), handle: h })
    }

    /// SSTP (Linux, userspace): connects core's system VPN profile (JSON) to `addr` ("ip:port", resolved outside the
    /// tunnel) and brings up the `foxy-ppp` device once IP flows (blocks up to 30 s).
    pub fn sstp_start(&self, profile: &str, addr: &str) -> Result<Instance> {
        let start = self.sym::<SstpStartFn>(b"engine_sstp_start")?;
        let (profile, addr) = (CString::new(profile)?, CString::new(addr)?);
        // SAFETY: NUL-terminated strings.
        let h = unsafe { start(profile.as_ptr(), addr.as_ptr()) };
        if h < 0 {
            return Err(anyhow!("{}", self.last_error()));
        }
        Ok(Instance { engine: self.clone(), handle: h })
    }

    /// A latency batch: one outbound-only instance of `kind` with `config`, probing each of `tags` (a warm-up GET to
    /// `url`, then the faster of two follow-ups) `concurrency` at a time. Events come from [`Batch::next`].
    #[allow(clippy::too_many_arguments)]
    pub fn measure_batch(&self, kind: Kind, config: &[u8], tags: &[String], url: &str, concurrency: u32, warm_ms: u32, follow_ms: u32, label: &str) -> Result<Batch> {
        let f = self.sym::<BatchFn>(b"engine_measure_batch")?;
        let (tags, url, label) = (CString::new(tags.join(","))?, CString::new(url)?, CString::new(label)?);
        // SAFETY: pointer + length of a live slice; NUL-terminated strings.
        let h = unsafe {
            f(kind as i32, config.as_ptr().cast(), config.len().try_into()?, tags.as_ptr(), url.as_ptr(), concurrency as i32, warm_ms as i32, follow_ms as i32, label.as_ptr())
        };
        if h < 0 {
            return Err(anyhow!("{}", self.last_error()));
        }
        Ok(Batch { engine: self.clone(), handle: h })
    }

    /// Real delay through an AmneziaWG (or WireGuard) server on a userspace netstack (no adapter). Returns ms.
    #[allow(clippy::too_many_arguments)]
    pub fn awg_measure(&self, uapi: &str, addrs: &[String], dns: &[String], mtu: u16, url: &str, warm_ms: u32, follow_ms: u32) -> Result<u32> {
        let f = self.sym::<AwgMeasureFn>(b"engine_awg_measure")?;
        let (addrs, dns, url) = (CString::new(addrs.join(","))?, CString::new(dns.join(","))?, CString::new(url)?);
        // SAFETY: as above.
        let ms = unsafe { f(uapi.as_ptr().cast(), uapi.len().try_into()?, addrs.as_ptr(), dns.as_ptr(), mtu.into(), url.as_ptr(), warm_ms as i32, follow_ms as i32) };
        if ms < 0 {
            return Err(anyhow!("{}", self.last_error()));
        }
        Ok(ms as u32)
    }
}

/// A running latency batch; cancelled on drop.
pub struct Batch {
    engine: Engine,
    handle: i64,
}

impl Batch {
    /// The next event (JSON: `{"started":bool,"error"?}`, `{"tag","begin"}`, `{"tag","ms"|"error"}`, `{"done"}`),
    /// waiting up to `wait_ms`; `None` when none came. After `done` the batch is gone.
    pub fn next(&self, wait_ms: u32) -> Option<String> {
        let f = self.engine.sym::<NextFn>(b"engine_measure_next").ok()?;
        let free = self.engine.sym::<FreeFn>(b"engine_free").ok()?;
        // SAFETY: the handle came from engine_measure_batch; the result is a malloc'd C string or NULL.
        unsafe {
            let p = f(self.handle, wait_ms as i32);
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            free(p);
            (!s.is_empty()).then_some(s)
        }
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if let Ok(f) = self.engine.sym::<CancelFn>(b"engine_measure_cancel") {
            // SAFETY: the handle came from engine_measure_batch.
            unsafe { f(self.handle) };
        }
    }
}

/// A running instance's probe, usable from another thread while the instance lives (a stopped instance's handle
/// answers false).
#[derive(Clone)]
pub struct Prober {
    engine: Engine,
    handle: i64,
}

impl Prober {
    pub fn probe(&self, tag: &str, url: &str, timeout_ms: u32) -> bool {
        Instance::probe_raw(&self.engine, self.handle, tag, url, timeout_ms)
    }
}

impl Instance {
    pub fn prober(&self) -> Prober {
        Prober { engine: self.engine.clone(), handle: self.handle }
    }

    fn probe_raw(engine: &Engine, handle: i64, tag: &str, url: &str, timeout_ms: u32) -> bool {
        let (Ok(tag), Ok(url)) = (CString::new(tag), CString::new(url)) else { return false };
        // SAFETY: the handle came from engine_start; NUL-terminated strings.
        engine.sym::<ProbeFn>(b"engine_probe").is_ok_and(|f| unsafe { f(handle, tag.as_ptr(), url.as_ptr(), timeout_ms as i32) } > 0)
    }

    /// One GET to `url` through this running instance's exit (sing-box: the outbound or endpoint `tag`; Xray: its
    /// first outbound): true when it answered within `timeout_ms`.
    pub fn probe(&self, tag: &str, url: &str, timeout_ms: u32) -> bool {
        Self::probe_raw(&self.engine, self.handle, tag, url, timeout_ms)
    }

    /// A PPP tunnel (Linux): its device, address, MTU and the server's DNS servers, as JSON.
    pub fn ppp_info(&self) -> Option<String> {
        let (f, free) = (self.engine.sym::<PppInfoFn>(b"engine_ppp_info").ok()?, self.engine.sym::<FreeFn>(b"engine_free").ok()?);
        // SAFETY: the handle came from a PPP start; the malloc'd answer is freed here.
        unsafe {
            let p = f(self.handle);
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            free(p);
            Some(s)
        }
    }

    /// AmneziaWG: every peer has completed a handshake.
    pub fn awg_handshaken(&self) -> bool {
        // SAFETY: the handle came from engine_awg_start.
        self.engine.sym::<AwgHandshakenFn>(b"engine_awg_handshaken").is_ok_and(|f| unsafe { f(self.handle) } == 1)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Ok(stop) = self.engine.sym::<StopFn>(b"engine_stop") {
            // SAFETY: handle came from engine_start and is stopped once.
            unsafe { stop(self.handle) };
        }
    }
}
