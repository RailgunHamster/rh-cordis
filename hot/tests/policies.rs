use rh_cordis::*;
use rh_cordis_hot::*;
use std::sync::Arc;
struct P(Manifest, u32);
impl Plugin for P {
    fn manifest(&self) -> &Manifest {
        &self.0
    }
    fn activate(&self, c: &mut Context<'_>) -> Result<()> {
        c.provide("v", self.1)
    }
}
fn p(v: u32) -> Arc<dyn Plugin> {
    let mut m = Manifest::new("p", Version::new(1, 0, v.into()));
    m.provides.push(Offer {
        id: "v".into(),
        version: Version::new(1, 0, 0),
        multi: false,
    });
    Arc::new(P(m, v))
}
#[test]
fn host_controls_exclusive_resource_and_next_start() {
    let mut rt = Runtime::default();
    rt.mount(p(1)).unwrap();
    let mut updates = Updates::default();
    updates
        .stage(&mut rt, "p", p(2), Policy::SafePoint)
        .unwrap();
    assert!(updates.activate(&mut rt, "p", Policy::Live).is_err());
    let b = rt.client().bind("v", VersionReq::STAR);
    assert_eq!(b.with::<u32, _>(|v| Ok(*v)).unwrap(), 1);
    updates.activate(&mut rt, "p", Policy::SafePoint).unwrap();
    assert_eq!(b.with::<u32, _>(|v| Ok(*v)).unwrap(), 2);
    updates
        .stage(&mut rt, "p", p(3), Policy::NextStart)
        .unwrap();
    assert!(updates.activate(&mut rt, "p", Policy::NextStart).is_err());
    let mut fresh = Runtime::default();
    updates
        .activate(&mut fresh, "p", Policy::NextStart)
        .unwrap();
    assert_eq!(
        fresh
            .client()
            .bind("v", VersionReq::STAR)
            .with::<u32, _>(|v| Ok(*v))
            .unwrap(),
        3
    );
}

#[test]
fn staged_switch_uses_the_provider_selected_by_the_host() {
    let mut runtime = Runtime::default();
    runtime.mount(p(1)).unwrap();
    let mut manifest = p(2).manifest().clone();
    manifest.id = "alternative".into();
    let candidate = Arc::new(P(manifest, 2));
    let mut updates = Updates::default();
    updates
        .stage(&mut runtime, "p", candidate, Policy::SafePoint)
        .unwrap();
    let binding = runtime.client().bind("v", VersionReq::STAR);
    assert_eq!(binding.with::<u32, _>(|v| Ok(*v)).unwrap(), 1);
    updates
        .activate(&mut runtime, "alternative", Policy::SafePoint)
        .unwrap();
    assert_eq!(binding.with::<u32, _>(|v| Ok(*v)).unwrap(), 2);
    assert_eq!(runtime.state("alternative"), Some(&State::Active));
    assert!(updates.pending().next().is_none());
}
