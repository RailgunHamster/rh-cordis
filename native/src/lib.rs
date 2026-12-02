//! Adapter for trusted in-process C ABI plugins. Calls and handover callbacks keep their instance alive.
use libloading::Library;
use rh_cordis::{
    Binding, BytesService, Context, Handover, Manifest, Plugin, Result, PROVIDER_SWITCHING,
};
use rh_cordis_abi::{Entry, HandoverV2, HostV2, PluginV2, Slice, Write, ABI_V2, ENTRY};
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
        let binding = deps.0.get(id).ok_or("undeclared dependency")?;
        let data = unsafe { bytes(input) }?;
        let result = binding.with::<BytesService, _>(|service| service.call(data))?;
        Ok(unsafe { write(out, Slice::new(&result)) })
    }))
    .map_or(-1, |result| match result {
        Ok(code) => code,
        Err(e) if e == PROVIDER_SWITCHING => rh_cordis_abi::RETRY_SWITCHING,
        Err(_) => -1,
    })
}
struct Module {
    api: PluginV2,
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
            let entry = unsafe { lib.get::<Entry>(ENTRY) }.map_err(|e|
                format!("missing cordis_plugin_v2 entry point; rebuild the plugin for Cordis ABI v2: {e}")
            )?;
            unsafe { entry() }
        };
        unsafe { Self::adopt(api, Some(lib)) }
    }
    /// # Safety
    /// The table and callbacks must obey cordis.h. On success the host owns one release(user).
    /// For externally registered callbacks their code must stay resident until release returns.
    pub unsafe fn from_table(api: *const PluginV2) -> Result<Self> {
        unsafe { Self::adopt(api, None) }
    }
    unsafe fn adopt(p: *const PluginV2, lib: Option<Library>) -> Result<Self> {
        if p.is_null() {
            return Err("null ABI table".into());
        }
        let header = p.cast::<u32>();
        if unsafe { header.read() } != ABI_V2
            || (unsafe { header.add(1).read() } as usize) < size_of::<PluginV2>()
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
    _host: Box<HostV2>,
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
        if code == rh_cordis_abi::RETRY_SWITCHING && !out.error {
            return Err(PROVIDER_SWITCHING.into());
        }
        if code != 0 || out.error {
            return Err(format!("{id} returned {code}, output error={}", out.error));
        }
        Ok(out.data)
    }
}
struct ForeignHandover {
    instance: Arc<Instance>,
    table: HandoverV2,
}
impl Handover for ForeignHandover {
    fn export(&self) -> Result<Vec<u8>> {
        let mut out = Output {
            data: vec![],
            error: false,
        };
        let code = unsafe {
            (self.table.export_state.unwrap())(
                self.instance.state,
                collect,
                (&mut out as *mut Output).cast(),
            )
        };
        if code != 0 || out.error {
            return Err(format!(
                "state export returned {code}, output error={}",
                out.error
            ));
        }
        Ok(out.data)
    }
    fn import(&self, state: &[u8]) -> Result<()> {
        if state.len() > MAX_OUTPUT {
            return Err("state exceeds the 256 MiB ABI limit".into());
        }
        let code =
            unsafe { (self.table.import_state.unwrap())(self.instance.state, Slice::new(state)) };
        if code != 0 {
            return Err(format!("state import returned {code}"));
        }
        Ok(())
    }
    fn resume(&self) -> Result<()> {
        let code = unsafe { (self.table.resume.unwrap())(self.instance.state) };
        if code != 0 {
            return Err(format!("state resume returned {code}"));
        }
        Ok(())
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
        let host = Box::new(HostV2 {
            abi_version: ABI_V2,
            struct_size: size_of::<HostV2>() as u32,
            context: (&mut *deps as *mut Dependencies).cast(),
            invoke,
        });
        let api = &self.module.api;
        let mut state = ptr::null_mut();
        let mut handover = HandoverV2::default();
        let code = unsafe { (api.start.unwrap())(api.user, &*host, &mut state, &mut handover) };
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
        match (
            handover.export_state,
            handover.import_state,
            handover.resume,
        ) {
            (Some(_), Some(_), Some(_)) => ctx.on_handover(Arc::new(ForeignHandover {
                instance: instance.clone(),
                table: handover,
            }))?,
            (None, None, None) => (),
            _ => return Err("incomplete ABI handover callbacks".into()),
        }
        for offer in &self.manifest.provides {
            let i = instance.clone();
            let id = offer.id.clone();
            ctx.provide(&offer.id, BytesService::new(move |data| i.call(&id, data)))?;
        }
        ctx.on_dispose(move || drop(instance));
        Ok(())
    }
}
