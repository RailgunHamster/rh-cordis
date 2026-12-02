//! Optional activation scheduler. The host reports when exclusive resources are quiescent.
use rh_cordis::{Plugin, Result, Runtime, State, DEFAULT_SWITCH_TIMEOUT};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Policy {
    Live,
    SafePoint,
    NextStart,
}
struct Pending {
    current_id: String,
    policy: Policy,
    candidate: Arc<dyn Plugin>,
}
pub struct Updates {
    pending: BTreeMap<String, Pending>,
    timeout: Duration,
}
impl Default for Updates {
    fn default() -> Self {
        Self::new(DEFAULT_SWITCH_TIMEOUT)
    }
}
impl Updates {
    pub fn new(timeout: Duration) -> Self {
        Self {
            pending: BTreeMap::new(),
            timeout,
        }
    }

    /// Prepare an authenticated artifact with rh-cordis-packages, then stage it for this host.
    /// # Safety
    /// The signing key must be authorized to run native code; the store must be host-controlled.
    #[cfg(feature = "packages")]
    pub unsafe fn stage_package(
        &mut self,
        rt: &mut Runtime,
        current_id: &str,
        prepared: &rh_cordis_packages::Prepared,
        policy: Policy,
    ) -> Result<()> {
        let p = unsafe { rh_cordis_native::NativePlugin::load(&prepared.path) }?;
        if p.manifest().id != prepared.release.plugin
            || p.manifest().version != prepared.release.version
        {
            return Err("loaded plugin does not match the signed release identity".into());
        }
        self.stage(rt, current_id, Arc::new(p), policy)
    }
    /// Stages the candidate under its own ID. The host chooses which active provider to replace.
    pub fn stage(
        &mut self,
        rt: &mut Runtime,
        current_id: &str,
        p: Arc<dyn Plugin>,
        policy: Policy,
    ) -> Result<()> {
        p.manifest().validate()?;
        if !rh_cordis::valid_id(current_id) {
            return Err(format!("invalid current provider id: {current_id}"));
        }
        let id = p.manifest().id.clone();
        if policy == Policy::Live {
            rt.switch_provider(current_id, p, self.timeout)?;
            self.pending.remove(&id);
        } else {
            self.pending.insert(
                id,
                Pending {
                    current_id: current_id.into(),
                    policy,
                    candidate: p,
                },
            );
        }
        Ok(())
    }
    pub fn pending(&self) -> impl Iterator<Item = (&str, Policy)> {
        self.pending.iter().map(|(k, p)| (k.as_str(), p.policy))
    }
    pub fn activate(&mut self, rt: &mut Runtime, id: &str, point: Policy) -> Result<()> {
        let pending = self.pending.get(id).ok_or("no staged plugin")?;
        if point != pending.policy {
            return Err("incorrect activation point".into());
        }
        if point == Policy::NextStart {
            if rt.state(id).is_some() || rt.state(&pending.current_id).is_some() {
                return Err("next-start update requires a fresh runtime".into());
            }
            let state = rt.mount(pending.candidate.clone())?;
            if state != State::Active {
                rt.unmount(id)?;
                return Err(format!("startup activation: {state:?}"));
            }
        } else {
            rt.switch_provider(&pending.current_id, pending.candidate.clone(), self.timeout)?
        }
        self.pending.remove(id);
        Ok(())
    }
}
