//! Optional activation scheduler. The host reports when exclusive resources are quiescent.
use rh_cordis::{Plugin, Result, Runtime, State};
use std::{collections::BTreeMap, sync::Arc};
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Policy {
    Live,
    SafePoint,
    NextStart,
}
#[derive(Default)]
pub struct Updates {
    pending: BTreeMap<String, (Policy, Arc<dyn Plugin>)>,
}
impl Updates {
    /// Prepare an authenticated artifact with rh-cordis-packages, then stage it for this host.
    /// # Safety
    /// The signing key must be authorized to run native code; the store must be host-controlled.
    #[cfg(feature = "packages")]
    pub unsafe fn stage_package(
        &mut self,
        rt: &mut Runtime,
        prepared: &rh_cordis_packages::Prepared,
        policy: Policy,
    ) -> Result<()> {
        let p = unsafe { rh_cordis_native::NativePlugin::load(&prepared.path) }?;
        if p.manifest().id != prepared.release.plugin
            || p.manifest().version != prepared.release.version
        {
            return Err("loaded plugin does not match the signed release identity".into());
        }
        self.stage(rt, Arc::new(p), policy)
    }
    pub fn stage(&mut self, rt: &mut Runtime, p: Arc<dyn Plugin>, policy: Policy) -> Result<()> {
        p.manifest().validate()?;
        let id = p.manifest().id.clone();
        if policy == Policy::Live {
            rt.replace(p)?;
            self.pending.remove(&id);
        } else {
            self.pending.insert(id, (policy, p));
        }
        Ok(())
    }
    pub fn pending(&self) -> impl Iterator<Item = (&str, Policy)> {
        self.pending.iter().map(|(k, (p, _))| (k.as_str(), *p))
    }
    pub fn activate(&mut self, rt: &mut Runtime, id: &str, point: Policy) -> Result<()> {
        let (expected, p) = self.pending.get(id).ok_or("no staged plugin")?;
        if point != *expected {
            return Err("incorrect activation point".into());
        }
        if point == Policy::NextStart {
            if rt.state(id).is_some() {
                return Err("next-start update requires a fresh runtime".into());
            }
            let state = rt.mount(p.clone())?;
            if state != State::Active {
                rt.unmount(id)?;
                return Err(format!("startup activation: {state:?}"));
            }
        } else {
            rt.replace(p.clone())?
        }
        self.pending.remove(id);
        Ok(())
    }
}
