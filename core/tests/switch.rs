use rh_cordis::*;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(4);
type Activate = dyn Fn(&mut Context<'_>) -> Result<()> + Send + Sync;
struct Module(Manifest, Box<Activate>);
impl Plugin for Module {
    fn manifest(&self) -> &Manifest {
        &self.0
    }
    fn activate(&self, ctx: &mut Context<'_>) -> Result<()> {
        (self.1)(ctx)
    }
}
fn module(
    id: &str,
    slots: &[&str],
    activate: impl Fn(&mut Context<'_>) -> Result<()> + Send + Sync + 'static,
) -> Module {
    let mut m = Manifest::new(id, Version::new(1, 0, 0));
    for &slot in slots {
        m.provides.push(Offer {
            id: slot.into(),
            version: Version::new(1, 0, 0),
            multi: false,
        });
    }
    Module(m, Box::new(activate))
}
fn number(id: &str, value: i32) -> Arc<dyn Plugin> {
    Arc::new(module(id, &["n"], move |ctx| ctx.provide("n", value)))
}
fn bind(client: &Client, id: &str) -> Binding {
    client.bind(id, VersionReq::STAR)
}
fn eventually(mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(
            start.elapsed() < LIMIT,
            "transition did not reach expected state"
        );
        thread::yield_now();
    }
}

struct Counter {
    data: Mutex<(u8, bool)>,
    events: Mutex<Vec<&'static str>>,
    fail_export: bool,
    fail_import: bool,
    refuse_resume: AtomicBool,
    importing: Option<mpsc::Sender<()>>,
    continue_import: Option<Mutex<mpsc::Receiver<()>>>,
}
impl Default for Counter {
    fn default() -> Self {
        Self {
            data: Mutex::new((0, true)),
            events: Mutex::new(Vec::new()),
            fail_export: false,
            fail_import: false,
            refuse_resume: AtomicBool::new(false),
            importing: None,
            continue_import: None,
        }
    }
}
impl Counter {
    fn write(&self) -> Result<u8> {
        let mut d = self.data.lock().unwrap();
        if d.1 {
            return Err("background writes paused".into());
        }
        d.0 += 1;
        Ok(d.0)
    }
}
impl Handover for Counter {
    fn export(&self) -> Result<Vec<u8>> {
        let mut d = self.data.lock().unwrap();
        d.1 = true;
        self.events.lock().unwrap().push("export");
        if self.fail_export {
            return Err("export declined".into());
        }
        Ok(vec![d.0])
    }
    fn import(&self, state: &[u8]) -> Result<()> {
        self.events.lock().unwrap().push("import");
        if let Some(entered) = &self.importing {
            entered.send(()).unwrap();
            self.continue_import
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .recv_timeout(LIMIT)
                .unwrap();
        }
        if self.fail_import {
            return Err("import declined".into());
        }
        self.data.lock().unwrap().0 = state[0];
        Ok(())
    }
    fn resume(&self) -> Result<()> {
        self.events.lock().unwrap().push("resume");
        if self.refuse_resume.load(Ordering::SeqCst) {
            return Err("writer could not resume".into());
        }
        self.data.lock().unwrap().1 = false;
        Ok(())
    }
}
fn counter(
    id: &'static str,
    state: Arc<Counter>,
    protocol: bool,
    dispose: impl Fn() + Send + Sync + 'static,
) -> Arc<dyn Plugin> {
    let dispose = Arc::new(dispose);
    Arc::new(module(id, &["counter", "owner"], move |ctx| {
        if protocol {
            ctx.on_handover(state.clone())?;
        }
        let state = state.clone();
        let dispose = dispose.clone();
        ctx.on_dispose(move || dispose());
        ctx.provide("owner", id.to_owned())?;
        ctx.provide(
            "counter",
            BytesService::new(move |request| match request {
                b"add" => Ok(vec![state.write()?]),
                _ => Ok(vec![state.data.lock().unwrap().0]),
            }),
        )
    }))
}

#[test]
fn accepted_write_is_transferred_or_resumed_for_same_and_cross_id_switches() {
    for next in ["original", "standby"] {
        for (fail_export, fail_import) in [(false, false), (false, true), (true, false)] {
            let mut r = Runtime::default();
            let source = Arc::new(Counter {
                data: Mutex::new((7, true)),
                fail_export,
                ..Default::default()
            });
            let target = Arc::new(Counter {
                fail_import,
                ..Default::default()
            });
            let (disposed, cleanup) = mpsc::channel();
            let old_when_disposed = source.clone();
            let replacement = counter(next, target, true, move || {
                // On rollback the private target releases its resources before source.resume.
                disposed.send(old_when_disposed.data.lock().unwrap().1).ok();
            });
            r.mount(counter("original", source.clone(), true, || {}))
                .unwrap();
            if next == "standby" {
                assert!(matches!(
                    r.mount(replacement.clone()).unwrap(),
                    State::Waiting(_)
                ));
            }
            r.mount(number("unrelated", 42)).unwrap();
            let client = r.client();
            let score = bind(&client, "counter");
            let owner = bind(&client, "owner");
            let unaffected = bind(&client, "n");
            let (entered, ready) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            thread::scope(|scope| {
                let binding = score.clone();
                let writer = scope.spawn(move || {
                    binding.with::<BytesService, _>(|service| {
                        entered.send(()).unwrap();
                        wait.recv_timeout(LIMIT).unwrap();
                        service.call(b"add")
                    })
                });
                ready.recv_timeout(LIMIT).unwrap();
                let swap = scope.spawn(|| r.switch_provider("original", replacement, LIMIT));
                eventually(|| owner.with::<String, _>(|_| Ok(())).is_err());
                assert!(score.with::<BytesService, _>(|s| s.call(b"read")).is_err());
                assert_eq!(unaffected.with::<i32, _>(|n| Ok(*n)).unwrap(), 42);
                assert_eq!(*source.events.lock().unwrap(), ["resume"]);
                release.send(()).unwrap();
                assert_eq!(writer.join().unwrap().unwrap(), [8]);
                assert_eq!(swap.join().unwrap().is_err(), fail_import || fail_export);
            });
            assert_eq!(
                score.with::<BytesService, _>(|s| s.call(b"read")).unwrap(),
                [8]
            );
            let failed = fail_import || fail_export;
            assert_eq!(
                owner.with::<String, _>(|s| Ok(s.clone())).unwrap(),
                if failed { "original" } else { next }
            );
            if failed {
                assert!(cleanup.recv_timeout(LIMIT).unwrap());
                assert_eq!(
                    *source.events.lock().unwrap(),
                    ["resume", "export", "resume"]
                );
                assert_eq!(source.write().unwrap(), 9);
                if next == "standby" {
                    assert!(matches!(r.state(next), Some(State::Waiting(_))));
                }
            } else {
                assert!(source.write().is_err());
                assert_eq!(*source.events.lock().unwrap(), ["resume", "export"]);
                if next != "original" {
                    assert_eq!(r.state("original"), None);
                }
            }
        }
    }
}

#[test]
fn declaration_mismatch_or_wrong_provider_cannot_remove_a_live_source() {
    for stateful in [true, false] {
        let mut r = Runtime::default();
        let source = Arc::new(Counter::default());
        r.mount(counter("original", source.clone(), stateful, || {}))
            .unwrap();
        let target = counter("new", Arc::new(Counter::default()), !stateful, || {});
        assert!(r.switch_provider("original", target, LIMIT).is_err());
        assert!(r
            .switch_provider("original", number("other", 0), LIMIT)
            .is_err());
        r.mount(number("third", 1)).unwrap();
        assert!(r
            .switch_provider(
                "original",
                counter("third", Arc::new(Counter::default()), stateful, || {}),
                LIMIT
            )
            .is_err());
        assert_eq!(r.state("original"), Some(&State::Active));
        assert_eq!(r.state("third"), Some(&State::Active));
        assert_eq!(source.events.lock().unwrap().len(), usize::from(stateful));
    }
}

#[test]
fn all_callback_cannot_switch_or_unmount_any_admitted_provider() {
    let multi = |id: &str| {
        let mut m = module(id, &["all"], |c| c.provide("all", 7));
        m.0.provides[0].multi = true;
        Arc::new(m)
    };
    let mut r = Runtime::default();
    r.mount(multi("a")).unwrap();
    r.mount(multi("b")).unwrap();
    let b = bind(&r.client(), "all");
    let values = b
        .with_all::<i32, _>(|v| {
            let error = r.replace(multi("b")).unwrap_err();
            assert!(error.contains("admitted call"), "{error}");
            assert!(r.unmount("a").unwrap_err().contains("admitted call"));
            Ok(*v)
        })
        .unwrap();
    assert_eq!(values, [7, 7]);
}

#[test]
fn unmount_drains_the_consumer_before_starting_the_waiting_provider() {
    let mut r = Runtime::default();
    r.mount(number("primary", 7)).unwrap();
    assert!(matches!(
        r.mount(number("fallback", 11)).unwrap(),
        State::Waiting(_)
    ));
    let mut consumer = module("consumer", &["work"], |ctx| ctx.provide("work", 1));
    consumer.0.requires.push(Need {
        id: "n".into(),
        version: VersionReq::STAR,
        optional: false,
    });
    r.mount(Arc::new(consumer)).unwrap();
    let client = r.client();
    let provider = bind(&client, "n");
    let consumer = bind(&client, "work");
    consumer
        .with::<i32, _>(|_| {
            assert!(r.unmount("primary").unwrap_err().contains("admitted call"));
            Ok(())
        })
        .unwrap();
    let (entered, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    thread::scope(|scope| {
        let worker = consumer.clone();
        let call = scope.spawn(move || {
            worker.with::<i32, _>(|_| {
                entered.send(()).unwrap();
                wait.recv_timeout(LIMIT).unwrap();
                Ok(())
            })
        });
        started.recv_timeout(LIMIT).unwrap();
        let timeout = Duration::from_millis(20);
        assert!(r
            .unmount_with_timeout("primary", timeout)
            .unwrap_err()
            .contains("timed out"));
        assert_eq!(provider.with::<i32, _>(|v| Ok(*v)).unwrap(), 7);
        assert_eq!(consumer.with::<i32, _>(|v| Ok(*v)).unwrap(), 1);
        let remove = scope.spawn(|| r.unmount("primary"));
        eventually(|| provider.with::<i32, _>(|_| Ok(())).is_err());
        assert!(consumer.with::<i32, _>(|_| Ok(())).is_err());
        release.send(()).unwrap();
        call.join().unwrap().unwrap();
        remove.join().unwrap().unwrap();
    });
    assert_eq!(provider.with::<i32, _>(|v| Ok(*v)).unwrap(), 11);
    assert_eq!(r.state("consumer"), Some(&State::Active));
}

#[test]
fn background_writes_start_only_for_the_selected_instance_and_resume_on_rejection() {
    for reject in [true, false] {
        let mut r = Runtime::default();
        let old = Arc::new(Counter::default());
        let (began, import_entered) = mpsc::channel();
        let (finish, release_import) = mpsc::channel();
        let new = Arc::new(Counter {
            refuse_resume: AtomicBool::new(reject),
            importing: Some(began),
            continue_import: Some(Mutex::new(release_import)),
            ..Default::default()
        });
        // These workers are owned by the plugins. Their writes never enter Binding.
        thread::scope(|threads| {
            let (send, recv) = mpsc::channel::<(Arc<Counter>, mpsc::Sender<Result<u8>>)>();
            threads.spawn(move || {
                for (instance, reply) in recv {
                    reply.send(instance.write()).unwrap();
                }
            });
            let background_write = |instance: &Arc<Counter>| {
                let (reply, result) = mpsc::channel();
                send.send((instance.clone(), reply)).unwrap();
                result.recv_timeout(LIMIT).unwrap()
            };
            assert!(background_write(&old).is_err());
            r.mount(counter("a", old.clone(), true, || {})).unwrap();
            assert_eq!(background_write(&old).unwrap(), 1);
            let target = counter("b", new.clone(), true, || {});
            assert!(matches!(
                r.mount(target.clone()).unwrap(),
                State::Waiting(_)
            ));
            assert!(background_write(&new).is_err());
            let client = r.client();
            let switching = threads.spawn(|| r.switch_provider("a", target, LIMIT));
            import_entered.recv_timeout(LIMIT).unwrap();
            assert!(background_write(&old).is_err());
            assert!(background_write(&new).is_err());
            assert_eq!(
                bind(&client, "owner")
                    .with::<String, _>(|_| Ok(()))
                    .unwrap_err(),
                PROVIDER_SWITCHING
            );
            finish.send(()).unwrap();
            assert_eq!(switching.join().unwrap().is_err(), reject);
            let (active, idle) = if reject { (&old, &new) } else { (&new, &old) };
            assert_eq!(background_write(active).unwrap(), 2);
            assert!(background_write(idle).is_err());
            assert_eq!(
                bind(&client, "counter")
                    .with::<BytesService, _>(|s| s.call(b"read"))
                    .unwrap(),
                [2]
            );
        });
    }
}

#[test]
fn rollback_resume_error_closes_source_until_successful_explicit_retry() {
    let mut r = Runtime::default();
    let source = Arc::new(Counter::default());
    r.mount(counter("old", source.clone(), true, || {}))
        .unwrap();
    source.refuse_resume.store(true, Ordering::SeqCst);
    let target = Arc::new(Counter {
        fail_import: true,
        ..Default::default()
    });
    let error = r
        .switch_provider("old", counter("new", target, true, || {}), LIMIT)
        .unwrap_err();
    assert!(error.contains("source failed to resume"));
    assert!(matches!(r.state("old"), Some(State::Failed(_))));
    let binding = bind(&r.client(), "counter");
    assert!(binding.with::<BytesService, _>(|s| s.call(b"add")).is_err());
    assert!(r.retry("old").is_err());
    source.refuse_resume.store(false, Ordering::SeqCst);
    assert_eq!(r.retry("old").unwrap(), State::Active);
    assert_eq!(
        binding.with::<BytesService, _>(|s| s.call(b"add")).unwrap(),
        [1]
    );
}

#[test]
fn switching_deadline_reopens_all_source_slots_without_exporting_early() {
    let mut r = Runtime::default();
    let old = Arc::new(Counter::default());
    r.mount(counter("old", old.clone(), true, || {})).unwrap();
    let client = r.client();
    let binding = bind(&client, "counter");
    let (entered, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    thread::scope(|scope| {
        let b = binding.clone();
        let writer = scope.spawn(move || {
            b.with::<BytesService, _>(|s| {
                entered.send(()).unwrap();
                wait.recv_timeout(LIMIT).unwrap();
                s.call(b"add")
            })
        });
        started.recv_timeout(LIMIT).unwrap();
        let error = r
            .switch_provider(
                "old",
                counter("new", Arc::default(), true, || {}),
                Duration::from_millis(20),
            )
            .unwrap_err();
        assert!(error.contains("timed out"));
        assert_eq!(*old.events.lock().unwrap(), ["resume"]);
        assert_eq!(
            bind(&client, "owner")
                .with::<String, _>(|s| Ok(s.clone()))
                .unwrap(),
            "old"
        );
        release.send(()).unwrap();
        assert_eq!(writer.join().unwrap().unwrap(), [1]);
    });
}

#[test]
fn a_late_import_is_discarded_before_publication() {
    let mut r = Runtime::default();
    let source = Arc::new(Counter::default());
    let (began, started) = mpsc::channel();
    let (release, finish) = mpsc::channel();
    let target = Arc::new(Counter {
        importing: Some(began),
        continue_import: Some(Mutex::new(finish)),
        ..Default::default()
    });
    r.mount(counter("source", source.clone(), true, || {}))
        .unwrap();
    let candidate = counter("candidate", target.clone(), true, || {});
    let budget = Duration::from_millis(250);
    thread::scope(|scope| {
        let switch = scope.spawn(|| r.switch_provider("source", candidate, budget));
        started.recv_timeout(LIMIT).unwrap();
        thread::sleep(budget);
        release.send(()).unwrap();
        assert!(switch.join().unwrap().unwrap_err().contains("timed out"));
    });
    assert_eq!(
        *source.events.lock().unwrap(),
        ["resume", "export", "resume"]
    );
    assert_eq!(*target.events.lock().unwrap(), ["import"]);
    assert_eq!(
        bind(&r.client(), "owner")
            .with::<String, _>(|s| Ok(s.clone()))
            .unwrap(),
        "source"
    );
}
