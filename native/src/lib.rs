//! Adapter for trusted in-process C ABI plugins. Each service lease keeps its library and instance alive.
use libloading::Library;
use rh_cordis::{Binding, BytesService, Context, Manifest, Plugin, Result};
use rh_cordis_abi::{Entry, HostV1, PluginV1, Slice, Write, ABI_V1, ENTRY};
use std::{collections::BTreeMap, ffi::c_void, mem::size_of, path::Path, ptr, sync::Arc};

const MAX_OUTPUT: usize = 256 * 1024 * 1024;
/// # Safety
/// A nonempty slice must point to initialized bytes readable for the returned lifetime.
pub unsafe fn bytes<'a>(s: Slice) -> Result<&'a [u8]> {
    if s.len == 0 {
        return Ok(&[]);
    }
    if s.ptr.is_null() || s.len > isize::MAX as usize {
        return Err("invalid ABI slice".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(s.ptr, s.len) })
}
struct Output {
    data: Vec<u8>,
    error: bool,
}
unsafe extern "C" fn collect(user: *mut c_void, s: Slice) -> i32 {
    let o = unsafe { &mut *user.cast::<Output>() };
    match unsafe { bytes(s) } {
        Ok(b)
            if b.len() <= MAX_OUTPUT.saturating_sub(o.data.len())
                && o.data.try_reserve(b.len()).is_ok() =>
        {
            o.data.extend_from_slice(b);
            0
        }
        _ => {
            o.error = true;
            -1
        }
    }
}
struct Dependencies(BTreeMap<String, Binding>);
unsafe extern "C" fn invoke(
    user: *mut c_void,
    id: Slice,
    input: Slice,
    write: Write,
    out: *mut c_void,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<i32> {
        let deps = unsafe { &*user.cast::<Dependencies>() };
        let id = std::str::from_utf8(unsafe { bytes(id) }?).map_err(|e| e.to_string())?;
        let service = deps
            .0
            .get(id)
            .ok_or("undeclared dependency")?
            .get::<BytesService>()?;
        let result = service.call(unsafe { bytes(input) }?)?;
        Ok(unsafe { write(out, Slice::new(&result)) })
    }))
    .ok()
    .and_then(|x| x.ok())
    .unwrap_or(-1)
}
struct Module {
    api: PluginV1,
    _library: Option<Library>,
}
// ABI contract: callbacks (including instance teardown) and userdata support concurrent host threads.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}
impl Drop for Module {
    fn drop(&mut self) {
        if let Some(f) = self.api.release {
            unsafe { f(self.api.user) }
        }
    }
}
pub struct NativePlugin {
    manifest: Manifest,
    module: Arc<Module>,
}
impl NativePlugin {
    /// # Safety
    /// Loading executes native code. The file must be trusted and implement the ABI in cordis.h.
    pub unsafe fn load(path: &Path) -> Result<Self> {
        let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
        let lib = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
        let api = {
            let entry = unsafe { lib.get::<Entry>(ENTRY) }.map_err(|e| e.to_string())?;
            unsafe { entry() }
        };
        unsafe { Self::adopt(api, Some(lib)) }
    }
    /// # Safety
    /// The table and callbacks must obey cordis.h. On success the host owns one release(user).
    /// For externally registered callbacks their code must stay resident until release returns.
    pub unsafe fn from_table(api: *const PluginV1) -> Result<Self> {
        unsafe { Self::adopt(api, None) }
    }
    unsafe fn adopt(p: *const PluginV1, lib: Option<Library>) -> Result<Self> {
        if p.is_null() {
            return Err("null ABI table".into());
        }
        let header = p.cast::<u32>();
        if unsafe { header.read() } != ABI_V1
            || (unsafe { header.add(1).read() } as usize) < size_of::<PluginV1>()
        {
            return Err("unsupported ABI version or table size".into());
        }
        let api = unsafe { p.read() };
        if api.start.is_none() || api.call.is_none() || api.stop.is_none() {
            return Err("incomplete ABI table".into());
        }
        if api.manifest.len > 1024 * 1024 {
            return Err("manifest too large".into());
        }
        let manifest: Manifest =
            serde_json::from_slice(unsafe { bytes(api.manifest) }?).map_err(|e| e.to_string())?;
        manifest.validate()?;
        Ok(Self {
            manifest,
            module: Arc::new(Module { api, _library: lib }),
        })
    }
}
struct Instance {
    module: Arc<Module>,
    state: *mut c_void,
    _host: Box<HostV1>,
    _deps: Box<Dependencies>,
}
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe { (self.module.api.stop.unwrap())(self.state) }
    }
}
impl Instance {
    fn call(&self, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Output {
            data: vec![],
            error: false,
        };
        let code = unsafe {
            (self.module.api.call.unwrap())(
                self.state,
                Slice::new(id.as_bytes()),
                Slice::new(data),
                collect,
                (&mut out as *mut Output).cast(),
            )
        };
        if code != 0 || out.error {
            return Err(format!("{id} returned {code}, output error={}", out.error));
        }
        Ok(out.data)
    }
}
impl Plugin for NativePlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    fn activate(&self, ctx: &mut Context<'_>) -> Result<()> {
        let mut deps = Box::new(Dependencies(BTreeMap::new()));
        for n in &self.manifest.requires {
            deps.0.insert(n.id.clone(), ctx.dependency(&n.id)?);
        }
        let host = Box::new(HostV1 {
            abi_version: ABI_V1,
            struct_size: size_of::<HostV1>() as u32,
            context: (&mut *deps as *mut Dependencies).cast(),
            invoke,
        });
        let api = &self.module.api;
        let mut state = ptr::null_mut();
        let code = unsafe { (api.start.unwrap())(api.user, &*host, &mut state) };
        if code != 0 {
            if !state.is_null() {
                unsafe { (api.stop.unwrap())(state) }
            }
            return Err(format!("start returned {code}"));
        }
        let instance = Arc::new(Instance {
            module: self.module.clone(),
            state,
            _host: host,
            _deps: deps,
        });
        for offer in &self.manifest.provides {
            let i = instance.clone();
            let id = offer.id.clone();
            ctx.provide(
                &offer.id,
                BytesService(Arc::new(move |data| i.call(&id, data))),
            )?;
        }
        ctx.on_dispose(move || drop(instance));
        Ok(())
    }
}
