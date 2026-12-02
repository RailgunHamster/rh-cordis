use ed25519_dalek::VerifyingKey;
use rh_cordis::{BytesService, Runtime, State, VersionReq};
use rh_cordis_hot::{Policy, Updates};
use rh_cordis_native::NativePlugin;
use rh_cordis_packages::{prepare, Directory, Transfer, DEFAULT_LIMIT};
use std::{env, fs, path::Path, sync::Arc};
fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [old, release, public, store, platform] = args.as_slice() else {
        return Err("expected OLD RELEASE PUBLIC_KEY STORE PLATFORM".into());
    };
    let mut rt = Runtime::default();
    let v1 = unsafe { NativePlugin::load(Path::new(old)) }?;
    assert_eq!(rt.mount(Arc::new(v1))?, State::Active);
    let binding = rt.client().bind("echo", VersionReq::STAR);
    assert_eq!(
        binding.with::<BytesService, _>(|echo| echo.call(b"A"))?,
        b"A"
    );
    let trusted = VerifyingKey::from_bytes(&fs::read(public)?.as_slice().try_into()?)?;
    let p = prepare(
        &Directory(release.into()),
        "demo.echo",
        platform,
        &trusted,
        Some(Path::new(old)),
        Path::new(store),
        DEFAULT_LIMIT,
    )?;
    assert_eq!(p.transfer, Transfer::Delta);
    let mut updates = Updates::default();
    unsafe { updates.stage_package(&mut rt, "demo.echo", &p, Policy::Live) }?;
    assert_eq!(
        binding.with::<BytesService, _>(|echo| echo.call(b"B"))?,
        b"v2:B"
    );
    println!("Verified signed delta and a cached binding calling the updated native plugin.");
    Ok(())
}
