use crate::{
    model::{Effects, Value},
    Context, Manifest, Need, Plugin, Result, VersionReq,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, RwLock, Weak},
};

struct Generation {
    manifest: Manifest,
    services: BTreeMap<String, Value>,
    _effects: Effects,
    _plugin: Arc<dyn Plugin>,
}
type Registry = BTreeMap<String, Arc<Generation>>;
#[derive(Default)]
struct Published {
    graph: Registry,
    slots: BTreeMap<String, Vec<(crate::Version, Arc<Generation>)>>,
}
impl Published {
    fn insert(&mut self, g: Arc<Generation>) {
        for offer in &g.manifest.provides {
            let providers = self.slots.entry(offer.id.clone()).or_default();
            let pos = providers.partition_point(|(_, p)| p.manifest.id < g.manifest.id);
            providers.insert(pos, (offer.version.clone(), g.clone()));
        }
        self.graph.insert(g.manifest.id.clone(), g);
    }
}
#[derive(Clone, Default)]
pub struct Client(Arc<RwLock<Published>>);
#[derive(Clone)]
pub struct Binding {
    client: Weak<RwLock<Published>>,
    id: String,
    version: VersionReq,
}
/// Retains service, registered cleanup and native module for the entire call or session.
pub struct Lease<T> {
    value: Arc<T>,
    _generation: Arc<Generation>,
}
impl<T> Deref for Lease<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl Client {
    pub fn bind(&self, id: &str, version: VersionReq) -> Binding {
        Binding {
            client: Arc::downgrade(&self.0),
            id: id.into(),
            version,
        }
    }
}
impl Binding {
    pub fn all<T: Send + Sync + 'static>(&self) -> Vec<Lease<T>> {
        let Some(client) = self.client.upgrade() else {
            return vec![];
        };
        let guard = client.read().unwrap();
        guard
            .slots
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter_map(|(v, g)| {
                if !self.version.matches(v) {
                    return None;
                }
                Some(Lease {
                    value: g.services.get(&self.id)?.clone().downcast().ok()?,
                    _generation: g.clone(),
                })
            })
            .collect()
    }
    pub fn get<T: Send + Sync + 'static>(&self) -> Result<Lease<T>> {
        let client = self.client.upgrade().ok_or("runtime closed")?;
        let guard = client.read().unwrap();
        let mut providers = guard
            .slots
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter(|(v, _)| self.version.matches(v));
        let (_, g) = providers
            .next()
            .ok_or_else(|| format!("no compatible provider: {}", self.id))?;
        if providers.next().is_some() {
            return Err(format!("ambiguous service: {} (use all)", self.id));
        }
        let value = g.services[&self.id]
            .clone()
            .downcast()
            .map_err(|_| format!("incorrect service type: {}", self.id))?;
        Ok(Lease {
            value,
            _generation: g.clone(),
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum State {
    Active,
    Waiting(String),
    Unsupported(String),
    Failed(String),
}
#[derive(Debug, Clone, serde::Serialize)]
pub struct Diagnostic {
    pub manifest: Manifest,
    pub state: State,
    pub last_replacement_error: Option<String>,
}
struct Entry {
    plugin: Arc<dyn Plugin>,
    state: State,
    last_error: Option<String>,
}
#[derive(Default)]
pub struct Runtime {
    entries: BTreeMap<String, Entry>,
    client: Client,
    capabilities: BTreeSet<String>,
}
impl Runtime {
    pub fn new(capabilities: impl IntoIterator<Item = String>) -> Self {
        Self {
            capabilities: capabilities.into_iter().collect(),
            entries: BTreeMap::new(),
            client: Client::default(),
        }
    }
    pub fn client(&self) -> Client {
        self.client.clone()
    }
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.entries
            .values()
            .map(|e| Diagnostic {
                manifest: e.plugin.manifest().clone(),
                state: e.state.clone(),
                last_replacement_error: e.last_error.clone(),
            })
            .collect()
    }
    pub fn state(&self, id: &str) -> Option<&State> {
        self.entries.get(id).map(|e| &e.state)
    }
    pub fn mount(&mut self, plugin: Arc<dyn Plugin>) -> Result<State> {
        let m = plugin.manifest();
        m.validate()?;
        let id = m.id.clone();
        if self.entries.contains_key(&id) {
            return Err(format!("plugin already installed: {id}"));
        }
        self.entries.insert(
            id.clone(),
            Entry {
                plugin,
                state: State::Waiting(String::new()),
                last_error: None,
            },
        );
        self.reconcile();
        Ok(self.entries[&id].state.clone())
    }
    pub fn retry(&mut self, id: &str) -> Result<State> {
        let e = self
            .entries
            .get_mut(id)
            .ok_or_else(|| format!("unknown plugin: {id}"))?;
        if matches!(e.state, State::Failed(_)) {
            e.state = State::Waiting(String::new())
        }
        self.reconcile();
        Ok(self.entries[id].state.clone())
    }
    /// Replaces an active generation only after validating and starting its candidate.
    /// Plugins stage side effects in Context, and hosts defer exclusive resources to a safe point.
    pub fn replace(&mut self, plugin: Arc<dyn Plugin>) -> Result<()> {
        let id = plugin.manifest().id.clone();
        if !matches!(self.state(&id), Some(State::Active)) {
            return Err(format!("no active plugin: {id}"));
        }
        let result = self.replace_inner(&id, plugin);
        if let Err(e) = &result {
            self.entries.get_mut(&id).unwrap().last_error = Some(e.clone());
        }
        result
    }
    fn replace_inner(&mut self, id: &str, plugin: Arc<dyn Plugin>) -> Result<()> {
        let m = plugin.manifest();
        m.validate()?;
        let mut view = self.client.0.read().unwrap().graph.clone();
        view.remove(id);
        if let Some(reason) = blocker(m, &view, &self.capabilities) {
            return Err(format!("{reason:?}"));
        }
        // Validate the proposed topology, including cycles introduced by a live replacement.
        let proposed: Vec<_> = view
            .values()
            .map(|g| &g.manifest)
            .chain(std::iter::once(m))
            .collect();
        if !resolvable(&proposed) {
            return Err(
                "replacement would strand an active consumer or introduce a dependency cycle"
                    .into(),
            );
        }
        let generation = self.start(plugin.clone())?;
        let previous = self.client.0.read().unwrap().graph[id].clone();
        for offer in &m.provides {
            if previous
                .manifest
                .provides
                .iter()
                .any(|p| p.id == offer.id && p.version.major == offer.version.major)
                && previous.services[&offer.id].as_ref().type_id()
                    != generation.services[&offer.id].as_ref().type_id()
            {
                return Err(format!("incompatible Rust service type: {}", offer.id));
            }
        }
        view.insert(id.into(), generation);
        self.publish(view);
        self.entries.insert(
            id.into(),
            Entry {
                plugin,
                state: State::Active,
                last_error: None,
            },
        );
        self.reconcile();
        Ok(())
    }
    pub fn unmount(&mut self, id: &str) -> Result<()> {
        if self.entries.remove(id).is_none() {
            return Err(format!("unknown plugin: {id}"));
        }
        let mut view = self.client.0.read().unwrap().graph.clone();
        view.remove(id);
        loop {
            let blocked: Vec<_> = view
                .iter()
                .filter_map(|(id, g)| {
                    blocker(&g.manifest, &view, &self.capabilities)
                        .map(|reason| (id.clone(), reason))
                })
                .collect();
            if blocked.is_empty() {
                break;
            }
            for (id, reason) in blocked {
                view.remove(&id);
                self.entries.get_mut(&id).unwrap().state = reason;
            }
        }
        self.publish(view);
        self.reconcile();
        Ok(())
    }
    fn publish(&self, next: Registry) {
        let mut published = Published::default();
        for (_, g) in next {
            published.insert(g)
        }
        let retired = {
            let mut guard = self.client.0.write().unwrap();
            std::mem::replace(&mut *guard, published)
        };
        drop(retired); // user cleanup must never run while the registry is locked
    }
    fn start(&self, p: Arc<dyn Plugin>) -> Result<Arc<Generation>> {
        let m = p.manifest().clone();
        let mut ctx = Context {
            manifest: &m,
            client: self.client.clone(),
            services: BTreeMap::new(),
            effects: Effects::default(),
        };
        catch_unwind(AssertUnwindSafe(|| p.activate(&mut ctx)))
            .map_err(|_| "panic during activation".to_string())??;
        if let Some(missing) = m
            .provides
            .iter()
            .find(|offer| !ctx.services.contains_key(&offer.id))
        {
            return Err(format!("missing declared service: {}", missing.id));
        }
        Ok(Arc::new(Generation {
            manifest: m.clone(),
            services: ctx.services,
            _effects: ctx.effects,
            _plugin: p,
        }))
    }
    fn reconcile(&mut self) {
        loop {
            let mut changed = false;
            let ids: Vec<_> = self.entries.keys().cloned().collect();
            for id in ids {
                let e = &self.entries[&id];
                if matches!(e.state, State::Active | State::Failed(_)) {
                    continue;
                }
                let p = e.plugin.clone();
                let m = p.manifest();
                let blocked = blocker(m, &self.client.0.read().unwrap().graph, &self.capabilities);
                let state = if let Some(reason) = blocked {
                    reason
                } else {
                    match self.start(p) {
                        Ok(g) => {
                            self.client.0.write().unwrap().insert(g);
                            changed = true;
                            State::Active
                        }
                        Err(e) => State::Failed(e),
                    }
                };
                self.entries.get_mut(&id).unwrap().state = state;
            }
            if !changed {
                break;
            }
        }
        let ids: Vec<_> = self.entries.keys().cloned().collect();
        for id in ids {
            if matches!(self.entries[&id].state, State::Waiting(_))
                && self.cycle(&id, &id, &mut BTreeSet::new())
            {
                self.entries.get_mut(&id).unwrap().state =
                    State::Waiting("dependency cycle".into());
            }
        }
    }
    fn cycle(&self, root: &str, id: &str, seen: &mut BTreeSet<String>) -> bool {
        if !seen.insert(id.into()) {
            return false;
        }
        let e = &self.entries[id];
        e.plugin
            .manifest()
            .requires
            .iter()
            .filter(|r| !r.optional)
            .any(|r| {
                let view = self.client.0.read().unwrap();
                if view.graph.values().any(|g| offers(&g.manifest, r)) {
                    return false;
                }
                drop(view);
                self.entries.iter().any(|(other, p)| {
                    matches!(p.state, State::Waiting(_))
                        && offers(p.plugin.manifest(), r)
                        && (other == root || self.cycle(root, other, seen))
                })
            })
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.publish(Registry::new());
    }
}
fn offers(m: &Manifest, n: &Need) -> bool {
    m.provides
        .iter()
        .any(|p| p.id == n.id && n.version.matches(&p.version))
}
fn blocker(m: &Manifest, view: &Registry, caps: &BTreeSet<String>) -> Option<State> {
    if let Some(c) = m.capabilities.difference(caps).next() {
        return Some(State::Unsupported(c.clone()));
    }
    for need in m.requires.iter().filter(|n| !n.optional) {
        if !view.values().any(|g| offers(&g.manifest, need)) {
            return Some(State::Waiting(format!(
                "requires {} {}",
                need.id, need.version
            )));
        }
    }
    for p in &m.provides {
        if view
            .values()
            .filter(|g| g.manifest.id != m.id)
            .flat_map(|g| &g.manifest.provides)
            .any(|other| other.id == p.id && !(p.multi && other.multi))
        {
            return Some(State::Waiting(format!(
                "exclusive service already occupied: {}",
                p.id
            )));
        }
    }
    None
}
fn resolvable(all: &[&Manifest]) -> bool {
    let mut ready: Vec<&Manifest> = vec![];
    loop {
        let before = ready.len();
        for m in all {
            if !ready.iter().any(|r| r.id == m.id)
                && m.requires
                    .iter()
                    .all(|n| n.optional || ready.iter().any(|r| offers(r, n)))
            {
                ready.push(m)
            }
        }
        if ready.len() == all.len() {
            return true;
        }
        if before == ready.len() {
            return false;
        }
    }
}
