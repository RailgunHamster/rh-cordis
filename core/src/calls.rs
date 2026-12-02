use crate::Result;
use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
#[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
use std::{sync::Condvar, time::Instant};

thread_local! {
    // A with_all callback can own permits for several providers at once.
    static HELD: RefCell<Vec<*const Gate>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
pub(super) struct Gate {
    counts: Mutex<Counts>,
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    drained: Condvar,
}

#[derive(Default)]
struct Counts {
    active: usize,
    paused: bool,
    failed: Option<String>,
}

impl Gate {
    pub(super) fn enter(self: &Arc<Self>) -> Result<Permit> {
        let mut counts = self.counts.lock().unwrap();
        if let Some(error) = &counts.failed {
            return Err(format!("provider unavailable: {error}"));
        }
        if counts.paused {
            return Err(crate::PROVIDER_SWITCHING.into());
        }
        counts.active += 1;
        HELD.with_borrow_mut(|gates| gates.push(Arc::as_ptr(self)));
        Ok(Permit(self.clone(), PhantomData))
    }

    fn leave(&self) {
        HELD.with_borrow_mut(|gates| {
            let index = gates.iter().rposition(|&p| std::ptr::eq(p, self)).unwrap();
            gates.swap_remove(index);
        });
        let mut counts = self.counts.lock().unwrap();
        counts.active -= 1;
        #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
        if counts.active == 0 && counts.paused {
            self.drained.notify_all();
        }
    }

    pub(super) fn held_here(&self) -> bool {
        HELD.with_borrow(|gates| gates.contains(&(self as *const Gate)))
    }

    pub(super) fn pause(&self) -> Pause<'_> {
        self.counts.lock().unwrap().paused = true;
        Pause {
            gate: self,
            retired: false,
        }
    }
    pub(super) fn recover(&self) {
        let mut counts = self.counts.lock().unwrap();
        counts.failed = None;
        counts.paused = false;
    }
}

// This permit removes itself from the admitting thread's HELD list on release.
pub(super) struct Permit(Arc<Gate>, PhantomData<Rc<()>>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.leave();
    }
}

pub(super) struct Pause<'a> {
    gate: &'a Gate,
    retired: bool,
}

impl Pause<'_> {
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    pub(super) fn drain(&self, budget: &Budget) -> Result<()> {
        if self.gate.counts.lock().unwrap().active != 0 {
            return Err("provider has outstanding calls; retry the switch".into());
        }
        budget.remaining().map(|_| ())
    }
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub(super) fn drain(&self, budget: &Budget) -> Result<()> {
        let mut counts = self.gate.counts.lock().unwrap();
        while counts.active != 0 {
            let remaining = budget.remaining()?;
            (counts, _) = self.gate.drained.wait_timeout(counts, remaining).unwrap();
        }
        budget.remaining().map(|_| ())
    }

    pub(super) fn commit(mut self) {
        self.retired = true;
    }

    pub(super) fn fail(mut self, reason: String) {
        self.gate.counts.lock().unwrap().failed = Some(reason);
        self.retired = true;
    }
}

impl Drop for Pause<'_> {
    fn drop(&mut self) {
        if !self.retired {
            self.gate.counts.lock().unwrap().paused = false;
        }
    }
}

pub(super) struct Budget {
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    start: Instant,
    timeout: Duration,
}
impl Budget {
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
            start: Instant::now(),
            timeout,
        }
    }
    pub(super) fn remaining(&self) -> Result<Duration> {
        #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
        let remaining = self.timeout.checked_sub(self.start.elapsed());
        #[cfg(all(target_family = "wasm", target_os = "unknown"))]
        let remaining = Some(self.timeout);
        remaining
            .filter(|t| !t.is_zero())
            .ok_or_else(|| "provider switch timed out".into())
    }
}
