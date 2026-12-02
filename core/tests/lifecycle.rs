use rh_cordis::*;
use std::sync::{mpsc, Arc, Mutex};
type Action = Box<dyn Fn(&mut Context<'_>) -> Result<()> + Send + Sync>;
struct TestPlugin(Manifest, Action);
impl Plugin for TestPlugin {
    fn manifest(&self) -> &Manifest {
        &self.0
    }
    fn activate(&self, c: &mut Context<'_>) -> Result<()> {
        (self.1)(c)
    }
}
fn manifest(id: &str, provided: &[&str], needed: &[&str]) -> Manifest {
    let mut m = Manifest::new(id, Version::new(1, 0, 0));
    m.provides = provided
        .iter()
        .map(|s| Offer {
            id: s.to_string(),
            version: Version::new(1, 0, 0),
            multi: false,
        })
        .collect();
    m.requires = needed
        .iter()
        .map(|s| Need {
            id: s.to_string(),
            version: "^1".parse().unwrap(),
            optional: false,
        })
        .collect();
    m
}
fn p(
    m: Manifest,
    f: impl Fn(&mut Context<'_>) -> Result<()> + Send + Sync + 'static,
) -> Arc<dyn Plugin> {
    Arc::new(TestPlugin(m, Box::new(f)))
}
fn provider(v: i32) -> Arc<dyn Plugin> {
    p(manifest("p", &["n"], &[]), move |c| c.provide("n", v))
}
#[test]
fn late_provider_unmount_remount_and_shutdown() {
    let mut r = Runtime::default();
    let client = r.client();
    let consumer = p(manifest("consumer", &["read"], &["n"]), |c| {
        let b = c.dependency("n")?;
        c.provide("read", b)
    });
    assert!(matches!(r.mount(consumer).unwrap(), State::Waiting(_)));
    r.mount(provider(1)).unwrap();
    let binding = client.bind("read", VersionReq::STAR);
    let read = || binding.with::<Binding, _>(|b| b.with::<i32, _>(|n| Ok(*n)));
    assert_eq!(read().unwrap(), 1);
    r.replace(provider(2)).unwrap();
    assert_eq!(read().unwrap(), 2);
    r.unmount("p").unwrap();
    assert!(read().is_err());
    assert!(matches!(r.state("consumer"), Some(State::Waiting(_))));
    r.mount(provider(3)).unwrap();
    assert_eq!(read().unwrap(), 3);
    drop(r);
    assert!(client
        .bind("n", VersionReq::STAR)
        .with::<i32, _>(|n| Ok(*n))
        .is_err());
}
#[test]
fn failed_start_rolls_back_services_and_cleanups_lifo_even_after_cleanup_panics() {
    let mut r = Runtime::default();
    let log = Arc::new(Mutex::new(vec![]));
    let events = log.clone();
    let plug = p(manifest("p", &["x"], &[]), move |c| {
        for i in 1..=3 {
            let log = events.clone();
            c.on_dispose(move || {
                log.lock().unwrap().push(i);
                if i == 2 {
                    panic!("cleanup")
                }
            });
        }
        c.provide("x", 1)?;
        Err("start failed".into())
    });
    assert!(matches!(r.mount(plug).unwrap(), State::Failed(_)));
    assert_eq!(*log.lock().unwrap(), [3, 2, 1]);
    assert!(r
        .client()
        .bind("x", VersionReq::STAR)
        .with::<i32, _>(|n| Ok(*n))
        .is_err());
}
#[test]
fn candidate_failure_preserves_old_generation_and_diagnostic() {
    let mut r = Runtime::default();
    r.mount(provider(7)).unwrap();
    for candidate in [
        p(manifest("p", &["n"], &[]), |_| panic!("candidate")),
        p(manifest("p", &["n"], &[]), |c| c.provide("n", "wrong type")),
    ] {
        assert!(r.replace(candidate).is_err());
        assert_eq!(r.state("p"), Some(&State::Active));
        assert_eq!(
            r.client()
                .bind("n", VersionReq::STAR)
                .with::<i32, _>(|n| Ok(*n))
                .unwrap(),
            7
        );
        assert!(r.diagnostics()[0].last_replacement_error.is_some());
    }
}
#[test]
fn running_request_releases_old_generation_only_when_finished() {
    let mut r = Runtime::default();
    let (disposed, events) = mpsc::channel();
    r.mount(p(manifest("p", &["n"], &[]), move |c| {
        let tx = disposed.clone();
        c.on_dispose(move || tx.send(()).unwrap());
        c.provide("n", 10)
    }))
    .unwrap();
    let b = r.client().bind("n", VersionReq::STAR);
    let worker = b.clone();
    let (entered, started) = mpsc::channel();
    let (go, wait) = mpsc::channel();
    let task = std::thread::spawn(move || {
        worker
            .with::<i32, _>(|old| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                assert_eq!(*old, 10);
                Ok(())
            })
            .unwrap();
    });
    started.recv().unwrap();
    assert!(r
        .unmount_with_timeout("p", std::time::Duration::from_millis(20))
        .is_err());
    assert_eq!(b.with::<i32, _>(|n| Ok(*n)).unwrap(), 10);
    assert!(events.try_recv().is_err());
    go.send(()).unwrap();
    task.join().unwrap();
    r.unmount("p").unwrap();
    assert!(b.with::<i32, _>(|n| Ok(*n)).is_err());
    events.try_recv().unwrap();
}
#[test]
fn cycle_optional_capabilities_conflict_and_versions_are_distinguishable() {
    let mut r = Runtime::default();
    r.mount(p(manifest("a", &["a"], &["b"]), |c| c.provide("a", 1)))
        .unwrap();
    r.mount(p(manifest("b", &["b"], &["a"]), |c| c.provide("b", 1)))
        .unwrap();
    assert!(matches!(r.state("a"),Some(State::Waiting(s)) if s.contains("cycle")));
    let mut m = manifest("optional", &[], &["missing"]);
    m.requires[0].optional = true;
    assert_eq!(r.mount(p(m, |_| Ok(()))).unwrap(), State::Active);
    let mut m = manifest("gpu", &[], &[]);
    m.capabilities.insert("compute".into());
    assert_eq!(
        r.mount(p(m, |_| Ok(()))).unwrap(),
        State::Unsupported("compute".into())
    );
    r.mount(provider(3)).unwrap();
    let mut wrong = manifest("wrong", &[], &["n"]);
    wrong.requires[0].version = "^2".parse().unwrap();
    assert!(matches!(r.mount(p(wrong,|_|Ok(()))).unwrap(),State::Waiting(s) if s.contains("^2")));
    assert!(matches!(
        r.mount(p(manifest("other", &["n"], &[]), |c| c.provide("n", 2)))
            .unwrap(),
        State::Waiting(_)
    ));
}
#[test]
fn multi_providers_and_replacement_that_would_break_dependents() {
    let mut r = Runtime::default();
    for (id, value) in [("a", 1), ("b", 2)] {
        let mut m = manifest(id, &["many"], &[]);
        m.provides[0].multi = true;
        r.mount(p(m, move |c| c.provide("many", value))).unwrap();
    }
    let b = r.client().bind("many", VersionReq::STAR);
    assert!(b.with::<i32, _>(|n| Ok(*n)).is_err());
    assert_eq!(b.with_all::<i32, _>(|n| Ok(*n)).unwrap(), [1, 2]);
    r.mount(provider(1)).unwrap();
    r.mount(p(manifest("user", &[], &["n"]), |_| Ok(())))
        .unwrap();
    assert!(r.replace(p(manifest("p", &[], &[]), |_| Ok(()))).is_err());
    let a = manifest("p", &["n"], &["many"]);
    r.replace(p(a, |c| c.provide("n", 2))).unwrap();
}
