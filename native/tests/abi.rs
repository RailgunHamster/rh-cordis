use rh_cordis::{Runtime, State};
use rh_cordis_abi::{HostV1, PluginV1, Slice, Write};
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
    for header in [[1u32, 8], [99, size_of::<PluginV1>() as u32]] {
        assert!(unsafe { NativePlugin::from_table(header.as_ptr().cast()) }.is_err());
    }
    assert!(unsafe { NativePlugin::from_table(std::ptr::null()) }.is_err());
}

#[test]
fn partially_started_native_instance_stops_and_releases_its_owner_once() {
    struct Counts {
        stops: AtomicUsize,
        releases: AtomicUsize,
    }
    unsafe extern "C" fn start(u: *mut c_void, _: *const HostV1, out: *mut *mut c_void) -> i32 {
        unsafe { *out = u };
        -7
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
    let mut counts = Counts {
        stops: 0.into(),
        releases: 0.into(),
    };
    let table = PluginV1 {
        abi_version: 1,
        struct_size: size_of::<PluginV1>() as u32,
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
