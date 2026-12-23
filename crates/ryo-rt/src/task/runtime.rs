//! What the turns of one worker have in common.

use core::any::Any;
use core::cell::Cell;
use core::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::host::{Backend, Services};
use super::turn::{TurnBuilder, TurnKind};
use super::{NoRecorder, Recorder};
use crate::desc::DescTable;
use crate::signal::Monotonic;
use crate::signal::node::Probe;
use crate::time::{Clock, SystemClock};

/// The time that a task has to unwind if nobody says otherwise: the grace
/// period of a shutdown.
pub const GRACE: Duration = Duration::from_secs(30);

/// The steps of a full budget: how many iterations a loop may make between
/// two looks at the clock and at what other threads have raised.
///
/// It is one number for the process. A slow check takes some 70 ns, or 350 ns
/// where it yields and nothing else is ready (`benches/task.rs`), so at this
/// many steps it adds less than a tenth of a nanosecond to an iteration, whose
/// own step takes 2 ns. A loop with an empty body then yields after 10 µs or
/// more, and one whose iterations take 1 µs, which is long, still lets the
/// others run every 4 ms.
pub const FULL_BUDGET: u32 = 4_096;

/// What the turns of one worker share: the image's descriptors, the back end,
/// the clock, and what each turn carries unless it is given its own. It is a
/// handle, cheap to clone, and stays on its worker.
#[derive(Clone)]
pub struct Runtime(pub(crate) Rc<Shared>);

pub(crate) struct Shared {
    pub(crate) descs: Arc<DescTable>,
    pub(crate) backend: Rc<dyn Backend>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) source: Arc<dyn Monotonic>,
    pub(crate) recorder: Rc<dyn Recorder>,
    pub(crate) services: Rc<Services>,
    pub(crate) grace: Duration,
    pub(crate) steps: u32,
    pub(crate) probe: Option<Rc<dyn Probe>>,
    pub(crate) turns: Cell<u32>,
    live: Rc<Cell<usize>>,
}

impl Runtime {
    /// A runtime for the image with the descriptors `descs`, whose code
    /// `backend` runs.
    pub fn builder(descs: Arc<DescTable>, backend: Rc<dyn Backend>) -> RuntimeBuilder {
        let clock = Arc::new(SystemClock);
        RuntimeBuilder {
            shared: Shared {
                descs,
                backend,
                clock: clock.clone(),
                source: clock,
                recorder: Rc::new(NoRecorder),
                services: Rc::default(),
                grace: GRACE,
                steps: FULL_BUDGET,
                probe: None,
                turns: Cell::new(0),
                live: Rc::default(),
            },
            services: Vec::new(),
        }
    }

    /// A turn of the kind `kind`, to be given what it needs and run.
    pub fn turn(&self, kind: TurnKind) -> TurnBuilder {
        TurnBuilder::new(self, kind, None)
    }

    /// The image's descriptors.
    pub fn descs(&self) -> &Arc<DescTable> {
        &self.0.descs
    }

    /// The clock that the program reads.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.0.clock
    }

    /// The source by which sleeps and deadlines go.
    pub fn source(&self) -> &Arc<dyn Monotonic> {
        &self.0.source
    }

    /// The tasks that are alive: the first of each turn that has begun, and
    /// every branch. For tests, which find none when their turns are over.
    pub fn live_tasks(&self) -> usize {
        self.0.live.get()
    }

    pub(crate) fn count_task(&self) -> Live {
        self.0.live.set(self.0.live.get() + 1);
        Live(self.0.live.clone())
    }
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("descs", &self.0.descs.len())
            .field("live_tasks", &self.live_tasks())
            .field("grace", &self.0.grace)
            .finish_non_exhaustive()
    }
}

/// Counts one live task until it is dropped.
pub(crate) struct Live(Rc<Cell<usize>>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Makes a [`Runtime`].
#[must_use]
pub struct RuntimeBuilder {
    pub(crate) shared: Shared,
    services: Vec<Rc<dyn Any>>,
}

impl RuntimeBuilder {
    /// Goes by `clock`, both for the program and for sleeps and deadlines.
    /// Without this it is the machine's ([`SystemClock`]).
    pub fn clock<C: Clock + Monotonic + 'static>(mut self, clock: Arc<C>) -> RuntimeBuilder {
        self.shared.clock = clock.clone();
        self.shared.source = clock;
        self
    }

    /// The recorder of every turn that is given no other.
    pub fn recorder(mut self, recorder: Rc<dyn Recorder>) -> RuntimeBuilder {
        self.shared.recorder = recorder;
        self
    }

    /// Something that every turn carries, found by its Rust type
    /// ([`crate::abi::NativeCx::service`]). A turn's own of that type goes
    /// first.
    pub fn service<T: Any>(mut self, service: T) -> RuntimeBuilder {
        self.services.push(Rc::new(service));
        self
    }

    /// The time that a task has to unwind ([`GRACE`] without this).
    pub fn grace(mut self, grace: Duration) -> RuntimeBuilder {
        self.shared.grace = grace;
        self
    }

    /// The steps of a full budget, at least 1 ([`FULL_BUDGET`] without this),
    /// for a test that looks at what checks do.
    pub fn budget(mut self, steps: u32) -> RuntimeBuilder {
        self.shared.steps = steps;
        self
    }

    /// The runtime.
    pub fn build(mut self) -> Runtime {
        self.shared.services = Rc::new(Services {
            own: self.services,
            then: None,
        });
        Runtime(Rc::new(self.shared))
    }
}

impl fmt::Debug for RuntimeBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeBuilder").finish_non_exhaustive()
    }
}
