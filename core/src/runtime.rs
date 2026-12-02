use crate::{
    calls::{Budget, Gate, Permit},
    model::{Effects, Value},
    Context, Handover, Manifest, Need, Plugin, Result, VersionReq,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, RwLock, Weak},
    time::Duration,
};

pub const DEFAULT_SWITCH_TIMEOUT: Duration = Duration::from_secs(5);

struct Generation {
    manifest: Manifest,
    services: BTreeMap<String, Value>,
    gate: Arc<Gate>,
    handover: Option<Arc<dyn Handover>>,
    _effects: Effects,
    _plugin: Arc<dyn Plugin>,
}
impl Generation {
    fn resume(&self) -> Result<()> {
        if let Some(hook) = &self.handover {
            catch_unwind(AssertUnwindSafe(|| hook.resume()))
                .map_err(|_| "panic resuming provider")??;
        }
        Ok(())
    }
}

/// Private to the synchronous binding call. Keeps the module loaded until return.
struct Call {
    generation: Arc<Generation>,
    // Release the reference to the module before announcing that the call has drained.
    _permit: Permit,
}
impl Call {
    fn enter<T: Send + Sync + 'static>(g: &Arc<Generation>, id: &str) -> Result<Self> {
        if !g.services[id].is::<T>() {
            return Err(format!("incorrect service type: {id}"));
        }
        Ok(Self {
            generation: g.clone(),
            _permit: g.gate.enter()?,
        })
    }
    fn value<T: Send + Sync + 'static>(&self, id: &str) -> &T {
        self.generation.services[id].downcast_ref::<T>().unwrap()
    }
}
type Registry = BTreeMap<String, Arc<Generation>>;
#[derive(Default)]
struct Published {
    graph: Registry,
    slots: BTreeMap<String, Vec<(crate::Version, Arc<Generation>)>>,
}
impl Published {
    fn from_graph(graph: Registry) -> Self {
        let mut published = Self::default();
        for generation in graph.into_values() {
            published.insert(generation);
        }
        published
    }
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
    /// Resolve the current generation for this invocation. Return caller-owned
    /// results; service types must not expose a callable handle to their instance.
    pub fn with<T: Send + Sync + 'static, R>(&self, f: impl FnOnce(&T) -> Result<R>) -> Result<R> {
        let client = self.client.upgrade().ok_or("runtime closed")?;
        let call = {
            let guard = client.read().unwrap();
            let mut providers = self.providers(&guard);
            let g = providers
                .next()
                .ok_or_else(|| format!("no compatible provider: {}", self.id))?;
            if providers.next().is_some() {
                return Err(format!("ambiguous service: {} (use with_all)", self.id));
            }
            Call::enter::<T>(g, &self.id)?
        };
        f(call.value(&self.id))
    }

    /// Acquire all matching providers from one registry snapshot before invoking any of them.
    pub fn with_all<T: Send + Sync + 'static, R>(
        &self,
        mut f: impl FnMut(&T) -> Result<R>,
    ) -> Result<Vec<R>> {
        let client = self.client.upgrade().ok_or("runtime closed")?;
        let calls = {
            let guard = client.read().unwrap();
            self.providers(&guard)
                .map(|g| Call::enter::<T>(g, &self.id))
                .collect::<Result<Vec<_>>>()?
        };
        calls.iter().map(|call| f(call.value(&self.id))).collect()
    }

    fn providers<'a>(
        &'a self,
        published: &'a Published,
    ) -> impl Iterator<Item = &'a Arc<Generation>> {
        published
            .slots
            .get(&self.id)
            .into_iter()
            .flatten()
            .filter(|(version, _)| self.version.matches(version))
            .map(|(_, generation)| generation)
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
            // A failed rollback keeps the original generation and its state selected,
            // but closed to calls. Explicit retry resumes that very generation.
            let retained = self.client.0.read().unwrap().graph.get(id).cloned();
            if let Some(generation) = retained {
                generation.resume()?;
                generation.gate.recover();
                e.state = State::Active;
                e.last_error = None;
                return Ok(State::Active);
            }
            e.state = State::Waiting(String::new())
        }
        self.reconcile();
        Ok(self.entries[id].state.clone())
    }
    /// Replace a generation with a candidate of the same ID.
    pub fn replace(&mut self, plugin: Arc<dyn Plugin>) -> Result<()> {
        let id = plugin.manifest().id.clone();
        self.switch_provider(&id, plugin, DEFAULT_SWITCH_TIMEOUT)
    }

    /// Switch all the old provider's slots in one publication. A waiting candidate ID
    /// may take over. After a cross-ID switch the old ID is no longer installed.
    ///
    /// The deadline includes preparation, draining and state transfer. Plugin hooks
    /// are synchronous and must return promptly: a hook cannot be forcibly cancelled.
    /// The deadline is checked again before publication.
    /// On browser Wasm without a host clock or a blocking wait, an outstanding call
    /// returns a retryable error immediately. Synchronous hooks have no wall-clock
    /// deadline there. A zero timeout rejects a switch on every target.
    pub fn switch_provider(
        &mut self,
        old_id: &str,
        plugin: Arc<dyn Plugin>,
        timeout: Duration,
    ) -> Result<()> {
        if !matches!(self.state(old_id), Some(State::Active)) {
            return Err(format!("no active plugin: {old_id}"));
        }
        let result = self.switch_inner(old_id, plugin, Budget::new(timeout));
        if let Err(e) = &result {
            self.entries.get_mut(old_id).unwrap().last_error = Some(e.clone());
        }
        result
    }
    fn switch_inner(
        &mut self,
        old_id: &str,
        plugin: Arc<dyn Plugin>,
        budget: Budget,
    ) -> Result<()> {
        let m = plugin.manifest();
        m.validate()?;
        let mut view = self.client.0.read().unwrap().graph.clone();
        let previous = view.remove(old_id).expect("active provider");
        if previous.gate.held_here() {
            return Err("cannot switch a provider from inside its own admitted call".into());
        }
        if view.contains_key(&m.id) {
            return Err(format!("candidate ID already active: {}", m.id));
        }
        budget.remaining()?;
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
        let mut shares_service = false;
        for offer in &m.provides {
            if let Some(old) = previous.manifest.provides.iter().find(|p| p.id == offer.id) {
                let a = &old.version;
                let b = &offer.version;
                if a.major == b.major {
                    if previous.services[&offer.id].as_ref().type_id()
                        != generation.services[&offer.id].as_ref().type_id()
                    {
                        return Err(format!("incompatible Rust service type: {}", offer.id));
                    }
                    shares_service |= old.multi == offer.multi
                        && (a.major > 0
                            || (a.minor == b.minor && (a.minor > 0 || a.patch == b.patch)));
                }
            }
        }
        if old_id != m.id && !shares_service {
            return Err("providers have no compatible service in common".into());
        }
        if previous.handover.is_some() != generation.handover.is_some() {
            return Err("both providers must register handover to transfer state".into());
        }

        let id = m.id.clone();
        view.insert(id.clone(), generation.clone());
        let next = Published::from_graph(view);
        let pause = previous.gate.pause();
        let mut exported = false;
        let transfer = (|| {
            pause.drain(&budget)?;
            if let (Some(source), Some(target)) = (&previous.handover, &generation.handover) {
                // Even a failed export can have stopped background writers.
                exported = true;
                let state = catch_unwind(AssertUnwindSafe(|| source.export()))
                    .map_err(|_| "panic during state export")??;
                budget.remaining()?;
                catch_unwind(AssertUnwindSafe(|| target.import(&state)))
                    .map_err(|_| "panic during state import")??;
                budget.remaining()?;
                generation.resume()?;
            }
            self.publish_before(next, &budget)
        })();
        if let Err(error) = transfer {
            // Release private resources before the source reclaims exclusive resources.
            drop(generation);
            if exported {
                if let Err(resume) = previous.resume() {
                    let reason = format!("{error}; source failed to resume: {resume}");
                    pause.fail(reason.clone());
                    self.entries.get_mut(old_id).unwrap().state = State::Failed(reason.clone());
                    return Err(reason);
                }
            }
            return Err(error);
        }
        pause.commit();
        self.entries.remove(old_id);
        self.entries.insert(
            id,
            Entry {
                plugin,
                state: State::Active,
                last_error: None,
            },
        );
        drop(previous);
        self.reconcile();
        Ok(())
    }
    pub fn unmount(&mut self, id: &str) -> Result<()> {
        self.unmount_with_timeout(id, DEFAULT_SWITCH_TIMEOUT)
    }

    /// Drain the provider and every consumer that would become unavailable before
    /// publishing their removal. Unmount destroys state; use switch_provider to migrate it.
    pub fn unmount_with_timeout(&mut self, id: &str, timeout: Duration) -> Result<()> {
        if !self.entries.contains_key(id) {
            return Err(format!("unknown plugin: {id}"));
        }
        let budget = Budget::new(timeout);
        let mut view = self.client.0.read().unwrap().graph.clone();
        let mut removed: Vec<_> = view.remove(id).into_iter().collect();
        let mut waiting = Vec::new();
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
                removed.push(view.remove(&id).unwrap());
                waiting.push((id, reason));
            }
        }
        if removed.iter().any(|g| g.gate.held_here()) {
            return Err("cannot unmount a provider from an affected admitted call".into());
        }
        let next = Published::from_graph(view);
        let pauses: Vec<_> = {
            let _registry = self.client.0.write().unwrap();
            removed.iter().map(|g| g.gate.pause()).collect()
        };
        let result = pauses
            .iter()
            .try_for_each(|p| p.drain(&budget))
            .and_then(|()| self.publish_before(next, &budget));
        if let Err(error) = result {
            let _registry = self.client.0.write().unwrap();
            drop(pauses); // Reopen the entire original set before admitting another call.
            return Err(error);
        }
        for pause in pauses {
            pause.commit();
        }
        self.entries.remove(id);
        for (consumer, reason) in waiting {
            self.entries.get_mut(&consumer).unwrap().state = reason;
        }
        // Retire consumers before providers, before starting a waiting fallback.
        for generation in removed.into_iter().rev() {
            drop(generation);
        }
        self.reconcile();
        Ok(())
    }
    fn publish_before(&self, next: Published, budget: &Budget) -> Result<()> {
        let retired = {
            let mut guard = self.client.0.write().unwrap();
            budget.remaining()?;
            std::mem::replace(&mut *guard, next)
        };
        drop(retired);
        Ok(())
    }
    fn publish(&self, next: Registry) {
        let published = Published::from_graph(next);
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
            handover: None,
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
            gate: Arc::default(),
            handover: ctx.handover,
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
                    match self.start(p).and_then(|g| {
                        g.resume()?;
                        Ok(g)
                    }) {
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
