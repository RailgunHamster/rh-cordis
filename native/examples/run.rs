use rh_cordis::{BytesService, Runtime, State, VersionReq};
use rh_cordis_native::NativePlugin;
use std::{env, path::Path, sync::Arc};
fn main() -> Result<(), String> {
    let path = env::args()
        .nth(1)
        .ok_or("expected a trusted echo plugin path")?;
    let mut rt = Runtime::default();
    let p = unsafe { NativePlugin::load(Path::new(&path)) }?;
    assert_eq!(rt.mount(Arc::new(p))?, State::Active);
    let reply = rt
        .client()
        .bind("echo", VersionReq::STAR)
        .with::<BytesService, _>(|service| service.call(b"hello from Rust"))?;
    assert_eq!(reply, b"hello from Rust");
    println!("{}", String::from_utf8_lossy(&reply));
    Ok(())
}
