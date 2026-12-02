#![no_std]
use core::ffi::c_void;
pub const ABI_V2: u32 = 2;
pub const RETRY_SWITCHING: i32 = -2;
pub const ENTRY: &[u8] = b"cordis_plugin_v2\0";
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slice {
    pub ptr: *const u8,
    pub len: usize,
}
impl Slice {
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}
pub type Write = unsafe extern "C" fn(*mut c_void, Slice) -> i32;
pub type Invoke = unsafe extern "C" fn(*mut c_void, Slice, Slice, Write, *mut c_void) -> i32;
#[repr(C)]
pub struct HostV2 {
    pub abi_version: u32,
    pub struct_size: u32,
    pub context: *mut c_void,
    pub invoke: Invoke,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HandoverV2 {
    pub export_state: Option<unsafe extern "C" fn(*mut c_void, Write, *mut c_void) -> i32>,
    pub import_state: Option<unsafe extern "C" fn(*mut c_void, Slice) -> i32>,
    pub resume: Option<unsafe extern "C" fn(*mut c_void) -> i32>,
}
pub type Start =
    unsafe extern "C" fn(*mut c_void, *const HostV2, *mut *mut c_void, *mut HandoverV2) -> i32;
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginV2 {
    pub abi_version: u32,
    pub struct_size: u32,
    pub manifest: Slice,
    pub user: *mut c_void,
    pub start: Option<Start>,
    pub call: Option<Invoke>,
    pub stop: Option<unsafe extern "C" fn(*mut c_void)>,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}
pub type Entry = unsafe extern "C" fn() -> *const PluginV2;
