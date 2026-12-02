use rh_cordis::{Runtime, State};
use rh_cordis_abi::{HandoverV2, HostV2, PluginV2, Slice, Write, ABI_V2};
use rh_cordis_native::NativePlugin;
use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

#[test]
fn short_table_and_unsupported_major_are_rejected_before_callbacks() {
    for header in [
        [ABI_V2, 8],
        [1, size_of::<PluginV2>() as u32],
        [99, size_of::<PluginV2>() as u32],
    ] {
        assert!(unsafe { NativePlugin::from_table(header.as_ptr().cast()) }.is_err());
    }
    assert!(unsafe { NativePlugin::from_table(std::ptr::null()) }.is_err());
}

#[test]
fn rejected_native_instances_stop_and_release_their_owner_once() {
    struct Counts {
        stops: AtomicUsize,
        releases: AtomicUsize,
        start_status: i32,
    }
    unsafe extern "C" fn start(
        u: *mut c_void,
        _: *const HostV2,
        out: *mut *mut c_void,
        handover: *mut HandoverV2,
    ) -> i32 {
        unsafe {
            *out = u;
            // Even a successful start must be torn down if it offers only part of handover.
            (*handover).resume = Some(resume);
            (*u.cast::<Counts>()).start_status
        }
    }
    unsafe extern "C" fn resume(_: *mut c_void) -> i32 {
        0
    }
    unsafe extern "C" fn call(_: *mut c_void, _: Slice, _: Slice, _: Write, _: *mut c_void) -> i32 {
        0
    }
    unsafe extern "C" fn stop(u: *mut c_void) {
        unsafe { &*u.cast::<Counts>() }
            .stops
            .fetch_add(1, Ordering::Relaxed);
    }
    unsafe extern "C" fn release(u: *mut c_void) {
        unsafe { &*u.cast::<Counts>() }
            .releases
            .fetch_add(1, Ordering::Relaxed);
    }
    for start_status in [-7, 0] {
        let mut counts = Counts {
            stops: 0.into(),
            releases: 0.into(),
            start_status,
        };
        let table = PluginV2 {
            abi_version: ABI_V2,
            struct_size: size_of::<PluginV2>() as u32,
            manifest: Slice::new(br#"{"id":"probe","version":"1.0.0"}"#),
            user: (&mut counts as *mut Counts).cast(),
            start: Some(start),
            call: Some(call),
            stop: Some(stop),
            release: Some(release),
        };
        {
            let mut rt = Runtime::default();
            let p = unsafe { NativePlugin::from_table(&table) }.unwrap();
            assert!(matches!(rt.mount(Arc::new(p)).unwrap(), State::Failed(_)));
            assert_eq!(counts.stops.load(Ordering::Relaxed), 1);
            assert_eq!(counts.releases.load(Ordering::Relaxed), 0);
        }
        assert_eq!(counts.releases.load(Ordering::Relaxed), 1);
    }
}
