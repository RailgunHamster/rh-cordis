use ed25519_dalek::SigningKey;
use rh_cordis_packages::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
struct Trace(Directory, Mutex<Vec<String>>);
impl Source for Trace {
    fn read(&self, n: &str, max: usize) -> Result<Vec<u8>> {
        self.1.lock().unwrap().push(n.into());
        self.0.read(n, max)
    }
}
struct Fixture {
    _tmp: tempfile::TempDir,
    key: SigningKey,
    source: Trace,
    base: PathBuf,
    store: PathBuf,
    new: Vec<u8>,
}
impl Fixture {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("old");
        let dest = d.path().join("release");
        let store = d.path().join("store");
        let mut seed = 42u64;
        let old: Vec<_> = (0..196608)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let mut new = old.clone();
        new[200..205].copy_from_slice(b"hello");
        fs::write(&base, &old).unwrap();
        let key = SigningKey::from_bytes(&[7; 32]);
        let release = build(
            &dest,
            ReleaseTarget {
                plugin: "demo",
                platform: "test",
                version: "2.0.0".parse().unwrap(),
            },
            &new,
            std::slice::from_ref(&base),
            80,
            &key,
        )
        .unwrap();
        assert_eq!(release.deltas.len(), 1);
        Self {
            _tmp: d,
            key,
            source: Trace(Directory(dest), Mutex::default()),
            base,
            store,
            new,
        }
    }
    fn run(&self, b: Option<&Path>) -> Result<Prepared> {
        prepare(
            &self.source,
            "demo",
            "test",
            &self.key.verifying_key(),
            b,
            &self.store,
            DEFAULT_LIMIT,
        )
    }
}
#[test]
fn direct_delta_cache_and_no_full_download() {
    let f = Fixture::new();
    let p = f.run(Some(&f.base)).unwrap();
    assert_eq!(p.transfer, Transfer::Delta);
    assert_eq!(fs::read(p.path).unwrap(), f.new);
    assert!(!f.source.1.lock().unwrap().iter().any(|s| s == "full.bin"));
    f.source.1.lock().unwrap().clear();
    assert_eq!(f.run(None).unwrap().transfer, Transfer::Cached);
    assert_eq!(f.source.1.lock().unwrap().len(), 2);
}
#[test]
fn corrupt_delta_falls_back_to_full_and_content_is_verified() {
    let f = Fixture::new();
    let hash = digest(&fs::read(&f.base).unwrap());
    fs::write(f.source.0 .0.join(format!("{hash}.zst")), b"corrupt").unwrap();
    assert_eq!(f.run(Some(&f.base)).unwrap().transfer, Transfer::Full);
    assert_eq!(f.run(None).unwrap().transfer, Transfer::Cached);
}
#[test]
fn unknown_base_or_first_install_uses_full() {
    let f = Fixture::new();
    fs::write(&f.base, b"other version").unwrap();
    assert_eq!(f.run(Some(&f.base)).unwrap().transfer, Transfer::Full);
    let f = Fixture::new();
    assert_eq!(f.run(None).unwrap().transfer, Transfer::Full);
}
#[test]
fn invalid_signature_identity_target_size_or_payload_cannot_install() {
    let f = Fixture::new();
    let key = f.key.verifying_key();
    for (id, platform, limit) in [
        ("another", "test", DEFAULT_LIMIT),
        ("demo", "other", DEFAULT_LIMIT),
        ("demo", "test", 1024),
    ] {
        assert!(prepare(&f.source, id, platform, &key, None, &f.store, limit).is_err());
    }
    fs::write(f.source.0 .0.join("full.bin"), b"bad").unwrap();
    assert!(f.run(None).is_err());
    assert!(!f.store.join(format!("{}.module", digest(&f.new))).exists());
    fs::write(f.source.0 .0.join("release.sig"), [0; 64]).unwrap();
    assert!(f.run(Some(&f.base)).is_err());
}
