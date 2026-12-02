//! Optional C host API. Runtime lifecycle calls are serialized; service calls never take the lifecycle lock.
use rh_cordis::{BytesService, Client, Plugin, Runtime, State, VersionReq};
use rh_cordis_abi::{PluginV1, Slice, Write};
use rh_cordis_native::{bytes, NativePlugin};
use std::{
    cell::RefCell,
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    ptr,
    sync::{Arc, Mutex},
};
pub struct Host {
    rt: Mutex<Runtime>,
    client: Client,
}
pub struct Handle(Arc<dyn Plugin>);
thread_local! {static ERROR:RefCell<String>=const{RefCell::new(String::new())};}
fn f(run: impl FnOnce() -> Result<i32, String>) -> i32 {
    let result =
        catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Err("panic in host bridge".into()));
    match result {
        Ok(s) => s,
        Err(e) => {
            ERROR.with(|m| *m.borrow_mut() = e);
            -1
        }
    }
}
unsafe fn string(s: Slice) -> Result<String, String> {
    std::str::from_utf8(unsafe { bytes(s) }?)
        .map(str::to_owned)
        .map_err(|e| e.to_string())
}
fn write_result(b: &[u8], cb: Write, user: *mut c_void) -> Result<i32, String> {
    if unsafe { cb(user, Slice::new(b)) } != 0 {
        return Err("output writer failed".into());
    }
    Ok(0)
}
// All exported pointer lifetimes and threading requirements are documented in cordis_host.h.
/// # Safety
/// The writer and its context must be valid until the callback returns.
#[no_mangle]
pub unsafe extern "C" fn cordis_error(write: Write, user: *mut c_void) -> i32 {
    let error = ERROR.with(|m| m.borrow().clone());
    f(|| write_result(error.as_bytes(), write, user))
}
/// # Safety
/// caps must be readable and out writable. Free a successful result exactly once.
#[no_mangle]
pub unsafe extern "C" fn cordis_host_new(caps: Slice, out: *mut *mut Host) -> i32 {
    f(|| {
        if out.is_null() {
            return Err("null output".into());
        }
        let caps: Vec<String> =
            serde_json::from_slice(unsafe { bytes(caps) }?).map_err(|e| e.to_string())?;
        let rt = Runtime::new(caps);
        let client = rt.client();
        unsafe {
            *out = Box::into_raw(Box::new(Host {
                rt: Mutex::new(rt),
                client,
            }))
        };
        Ok(0)
    })
}
/// # Safety
/// h must be null or an owned handle with no concurrent users.
#[no_mangle]
pub unsafe extern "C" fn cordis_host_free(h: *mut Host) {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h) })
    }
}
/// # Safety
/// The descriptor must satisfy cordis.h; out must be writable. Ownership transfers on success.
#[no_mangle]
pub unsafe extern "C" fn cordis_plugin_adopt(api: *const PluginV1, out: *mut *mut Handle) -> i32 {
    f(|| {
        if out.is_null() {
            return Err("null output".into());
        }
        let p = unsafe { NativePlugin::from_table(api) }?;
        unsafe { *out = Box::into_raw(Box::new(Handle(Arc::new(p)))) };
        Ok(0)
    })
}
/// # Safety
/// path must name a trusted plugin implementing cordis.h. out must be writable.
#[no_mangle]
pub unsafe extern "C" fn cordis_plugin_load(path: Slice, out: *mut *mut Handle) -> i32 {
    f(|| {
        if out.is_null() {
            return Err("null output".into());
        }
        unsafe { *out = ptr::null_mut() };
        let p = unsafe { NativePlugin::load(Path::new(&string(path)?)) }?;
        unsafe { *out = Box::into_raw(Box::new(Handle(Arc::new(p)))) };
        Ok(0)
    })
}
/// # Safety
/// p must be null or an owned, live handle with no concurrent users.
#[no_mangle]
pub unsafe extern "C" fn cordis_plugin_free(p: *mut Handle) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p) })
    }
}
/// # Safety
/// Both handles must remain live for this call, including nested activation callbacks.
#[no_mangle]
pub unsafe extern "C" fn cordis_install(h: *const Host, p: *const Handle, replace: u8) -> i32 {
    f(|| {
        let host = unsafe { h.as_ref() }.ok_or("null host")?;
        let p = &unsafe { p.as_ref() }.ok_or("null plugin")?.0;
        let mut rt = host.rt.try_lock().map_err(|_| "lifecycle busy")?;
        if replace != 0 {
            rt.replace(p.clone())?;
            return Ok(0);
        }
        Ok(match rt.mount(p.clone())? {
            State::Active => 0,
            State::Waiting(_) => 1,
            State::Unsupported(_) => 2,
            State::Failed(_) => 3,
        })
    })
}
/// # Safety
/// h must be live and id readable until this call returns.
#[no_mangle]
pub unsafe extern "C" fn cordis_unmount(h: *const Host, id: Slice) -> i32 {
    f(|| {
        unsafe { h.as_ref() }
            .ok_or("null host")?
            .rt
            .try_lock()
            .map_err(|_| "lifecycle busy")?
            .unmount(&unsafe { string(id) }?)?;
        Ok(0)
    })
}
/// # Safety
/// h, the writer and its context must remain valid through the callback.
#[no_mangle]
pub unsafe extern "C" fn cordis_diagnostics(h: *const Host, cb: Write, user: *mut c_void) -> i32 {
    f(|| {
        let host = unsafe { h.as_ref() }.ok_or("null host")?;
        let list = host
            .rt
            .try_lock()
            .map_err(|_| "lifecycle busy")?
            .diagnostics();
        let bytes = serde_json::to_vec(&list).map_err(|e| e.to_string())?;
        write_result(&bytes, cb, user)
    })
}
/// # Safety
/// Keep h, input slices, the output callback and its context valid for the entire call.
#[no_mangle]
pub unsafe extern "C" fn cordis_call(
    h: *const Host,
    id: Slice,
    version: Slice,
    input: Slice,
    cb: Write,
    user: *mut c_void,
) -> i32 {
    f(|| {
        let host = unsafe { h.as_ref() }.ok_or("null host")?;
        let req = VersionReq::parse(&unsafe { string(version) }?).map_err(|e| e.to_string())?;
        let service = host
            .client
            .bind(&unsafe { string(id) }?, req)
            .get::<BytesService>()?;
        write_result(&service.call(unsafe { bytes(input) }?)?, cb, user)
    })
}
