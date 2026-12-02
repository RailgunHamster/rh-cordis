//! Signed, immutable single-plugin releases. A patch is a zstd frame compressed against the exact base bytes.
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub const DEFAULT_LIMIT: usize = 256 * 1024 * 1024;
pub fn digest(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Artifact {
    pub hash: String,
    pub size: usize,
}
impl Artifact {
    fn new(b: &[u8]) -> Self {
        Self {
            hash: digest(b),
            size: b.len(),
        }
    }
    fn check(&self, b: &[u8]) -> Result<()> {
        if b.len() != self.size || digest(b) != self.hash {
            return Err("artifact hash or size mismatch".into());
        }
        Ok(())
    }
    fn valid(&self, limit: usize) -> bool {
        self.size <= limit && valid_hash(&self.hash)
    }
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Release {
    pub format: u32,
    pub plugin: String,
    pub platform: String,
    pub version: Version,
    pub full: Artifact,
    pub deltas: BTreeMap<String, Artifact>,
}
pub struct ReleaseTarget<'a> {
    pub plugin: &'a str,
    pub platform: &'a str,
    pub version: Version,
}
/// Publish into a new release directory, making all artifacts visible together. Supply the actual
/// bases for which direct deltas should be offered. Deltas larger than the threshold are omitted.
pub fn build(
    dest: &Path,
    target: ReleaseTarget<'_>,
    new: &[u8],
    bases: &[PathBuf],
    threshold: u8,
    key: &SigningKey,
) -> Result<Release> {
    let ReleaseTarget {
        plugin,
        platform,
        version,
    } = target;
    if plugin.is_empty() || platform.is_empty() || threshold > 100 {
        return Err("invalid package identity or delta threshold".into());
    }
    if dest.exists() {
        return Err("release directory already exists".into());
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let mut r = Release {
        format: 1,
        plugin: plugin.into(),
        platform: platform.into(),
        version,
        full: Artifact::new(new),
        deltas: BTreeMap::new(),
    };
    fs::write(stage.path().join("full.bin"), new)?;
    for path in bases {
        let old = fs::read(path)?;
        let base = digest(&old);
        if base == r.full.hash || r.deltas.contains_key(&base) {
            continue;
        }
        let mut encoder = zstd::bulk::Compressor::with_dictionary(7, &old)?;
        let patch = encoder.compress(new)?;
        if patch.len() as u128 * 100 >= new.len() as u128 * u128::from(threshold) {
            continue;
        }
        fs::write(stage.path().join(format!("{base}.zst")), &patch)?;
        r.deltas.insert(base, Artifact::new(&patch));
    }
    let json = serde_json::to_vec_pretty(&r)?;
    fs::write(stage.path().join("release.sig"), key.sign(&json).to_bytes())?;
    fs::write(stage.path().join("release.json"), &json)?;
    fs::rename(stage.path(), dest)?;
    Ok(r)
}
/// Hosts may implement this interface for their update service. The limit applies before allocation.
pub trait Source {
    fn read(&self, name: &str, max: usize) -> Result<Vec<u8>>;
}
fn bounded(reader: impl Read, max: usize) -> Result<Vec<u8>> {
    let mut data = vec![];
    reader
        .take((max as u64).saturating_add(1))
        .read_to_end(&mut data)?;
    if data.len() > max {
        return Err("artifact exceeds limit".into());
    }
    Ok(data)
}
pub struct Directory(pub PathBuf);
impl Source for Directory {
    fn read(&self, name: &str, max: usize) -> Result<Vec<u8>> {
        bounded(fs::File::open(self.0.join(name))?, max)
    }
}
#[cfg(feature = "http")]
pub struct Http(pub String);
#[cfg(feature = "http")]
impl Source for Http {
    fn read(&self, name: &str, max: usize) -> Result<Vec<u8>> {
        let response = ureq::get(&format!("{}/{}", self.0.trim_end_matches('/'), name)).call()?;
        bounded(response.into_body().into_reader(), max)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Cached,
    Delta,
    Full,
}
pub struct Prepared {
    pub path: PathBuf,
    pub release: Release,
    pub transfer: Transfer,
}
pub fn prepare(
    src: &dyn Source,
    plugin: &str,
    platform: &str,
    key: &VerifyingKey,
    base: Option<&Path>,
    store: &Path,
    limit: usize,
) -> Result<Prepared> {
    let json = src.read("release.json", 1024 * 1024)?;
    let sig = Signature::from_slice(&src.read("release.sig", 64)?)?;
    key.verify_strict(&json, &sig)?;
    let r: Release = serde_json::from_slice(&json)?;
    if r.format != 1 || r.plugin != plugin || r.platform != platform {
        return Err("wrong release identity, platform or format".into());
    }
    if !r.full.valid(limit)
        || r.deltas
            .iter()
            .any(|(k, v)| !valid_hash(k) || !v.valid(limit))
    {
        return Err("invalid release artifact or size limit".into());
    }
    fs::create_dir_all(store)?;
    let path = store.join(format!("{}.module", r.full.hash));
    let cached = || -> Result<()> {
        let b = bounded(fs::File::open(&path)?, r.full.size)?;
        r.full.check(&b)
    };
    if path.exists() {
        cached()?;
        return Ok(Prepared {
            path,
            release: r,
            transfer: Transfer::Cached,
        });
    }
    let delta = || -> Result<Vec<u8>> {
        let old = bounded(fs::File::open(base.ok_or("no installed base")?)?, limit)?;
        let hash = digest(&old);
        let entry = r.deltas.get(&hash).ok_or("no direct delta")?;
        let compressed = src.read(&format!("{hash}.zst"), entry.size)?;
        entry.check(&compressed)?;
        let mut decoder = zstd::bulk::Decompressor::with_dictionary(&old)?;
        let result = decoder.decompress(&compressed, r.full.size)?;
        r.full.check(&result)?;
        Ok(result)
    };
    let (bytes, transfer) = match delta() {
        Ok(v) => (v, Transfer::Delta),
        Err(_) => {
            let v = src.read("full.bin", r.full.size)?;
            r.full.check(&v)?;
            (v, Transfer::Full)
        }
    };
    let mut tmp = tempfile::NamedTempFile::new_in(store)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    if let Err(e) = tmp.persist_noclobber(&path) {
        if e.error.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.error.into());
        }
        cached()?
    }
    Ok(Prepared {
        path,
        release: r,
        transfer,
    })
}
