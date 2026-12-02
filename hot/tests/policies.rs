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
    updates.stage(&mut rt, p(2), Policy::SafePoint).unwrap();
    assert!(updates.activate(&mut rt, "p", Policy::Live).is_err());
    let b = rt.client().bind("v", VersionReq::STAR);
    assert_eq!(*b.get::<u32>().unwrap(), 1);
    updates.activate(&mut rt, "p", Policy::SafePoint).unwrap();
    assert_eq!(*b.get::<u32>().unwrap(), 2);
    updates.stage(&mut rt, p(3), Policy::NextStart).unwrap();
    assert!(updates.activate(&mut rt, "p", Policy::NextStart).is_err());
    let mut fresh = Runtime::default();
    updates
        .activate(&mut fresh, "p", Policy::NextStart)
        .unwrap();
    assert_eq!(
        *fresh
            .client()
            .bind("v", VersionReq::STAR)
            .get::<u32>()
            .unwrap(),
        3
    );
}
