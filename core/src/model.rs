use crate::{Binding, Client, Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};

pub type Result<T> = std::result::Result<T, String>;
pub(crate) type Value = Arc<dyn Any + Send + Sync>;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    pub version: Version,
    #[serde(default)]
    pub multi: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Need {
    pub id: String,
    pub version: VersionReq,
    #[serde(default)]
    pub optional: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub version: Version,
    #[serde(default)]
    pub provides: Vec<Offer>,
    #[serde(default)]
    pub requires: Vec<Need>,
    #[serde(default)]
    pub capabilities: BTreeSet<String>,
}
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}
impl Manifest {
    pub fn new(id: impl Into<String>, version: Version) -> Self {
        Self {
            id: id.into(),
            version,
            provides: vec![],
            requires: vec![],
            capabilities: BTreeSet::new(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        if !valid_id(&self.id) {
            return Err(format!("invalid plugin id: {}", self.id));
        }
        for ids in [
            self.provides.iter().map(|p| &p.id).collect::<Vec<_>>(),
            self.requires.iter().map(|p| &p.id).collect(),
        ] {
            let mut seen = BTreeSet::new();
            for id in ids {
                if !valid_id(id) || !seen.insert(id) {
                    return Err(format!("invalid or repeated service id: {id}"));
                }
            }
        }
        if self.capabilities.iter().any(|s| !valid_id(s)) {
            return Err("invalid capability id".into());
        }
        Ok(())
    }
}
pub trait Plugin: Send + Sync + 'static {
    fn manifest(&self) -> &Manifest;
    fn activate(&self, ctx: &mut Context<'_>) -> Result<()>;
}

/// A generation's state protocol. Export pauses background writers and snapshots
/// the state after admitted service calls have drained. A new generation starts
/// with writers paused. Resume starts them before first publication, or restores
/// the source after a failed handover (including a failed export).
/// Each activation owns private state and must register cleanup that stops its
/// workers and releases exclusive resources, including after a partial resume.
pub trait Handover: Send + Sync {
    fn export(&self) -> Result<Vec<u8>>;
    fn import(&self, state: &[u8]) -> Result<()>;
    fn resume(&self) -> Result<()>;
}
#[derive(Default)]
pub(crate) struct Effects(Vec<Box<dyn FnOnce() + Send + Sync>>);
impl Drop for Effects {
    fn drop(&mut self) {
        while let Some(f) = self.0.pop() {
            let _ = catch_unwind(AssertUnwindSafe(f));
        }
    }
}

/// An activation transaction. Services are visible to other plugins only after every offer is supplied.
pub struct Context<'a> {
    pub(crate) manifest: &'a Manifest,
    pub(crate) client: Client,
    pub(crate) services: BTreeMap<String, Value>,
    pub(crate) handover: Option<Arc<dyn Handover>>,
    pub(crate) effects: Effects,
}
impl Context<'_> {
    pub fn provide<T: Send + Sync + 'static>(&mut self, id: &str, value: T) -> Result<()> {
        if !self.manifest.provides.iter().any(|s| s.id == id) {
            return Err(format!("undeclared service: {id}"));
        }
        if self.services.contains_key(id) {
            return Err(format!("service provided twice: {id}"));
        }
        self.services.insert(id.to_owned(), Arc::new(value));
        Ok(())
    }
    pub fn dependency(&self, id: &str) -> Result<Binding> {
        let n = self
            .manifest
            .requires
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("undeclared dependency: {id}"))?;
        Ok(self.client.bind(&n.id, n.version.clone()))
    }
    pub fn on_dispose(&mut self, f: impl FnOnce() + Send + Sync + 'static) {
        self.effects.0.push(Box::new(f));
    }
    pub fn on_handover(&mut self, handover: Arc<dyn Handover>) -> Result<()> {
        if self.handover.is_some() {
            return Err("handover already registered for this activation".into());
        }
        self.handover = Some(handover);
        Ok(())
    }
}
type ByteCallback = dyn Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync;
/// Portable service type for hosts using the C ABI. Pure Rust services may expose any Send + Sync type.
pub struct BytesService(Box<ByteCallback>);
impl BytesService {
    pub fn new(call: impl Fn(&[u8]) -> Result<Vec<u8>> + Send + Sync + 'static) -> Self {
        Self(Box::new(call))
    }
    pub fn call(&self, data: &[u8]) -> Result<Vec<u8>> {
        (self.0)(data)
    }
}
