//! The Roc core on rift's path for the pure decisions that take no model (the `roc-core`
//! feature): each call site asks the Roc core the question it just answered in Rust, on plain
//! data, in families ([`decided`]: focus, the mode gate, the topology, lifecycle and workspace
//! questions): the Roc answer is rift's and the Rust answer its shadow. Equal, nothing more;
//! different (or no answer), tests fail, and a running Rift logs `roc-divergence:`, counts it
//! ([`Family`]) and goes on with the Roc answer.
//!
//! A question carries only the facts the Rust decision asked: a call site asks each fact
//! through an [`Asked`] (or, about a key, an [`AskedAbout`]), which remembers the answer under
//! `roc-core` and is only a call without it. A Roc decision reading any other fact diverges.

#[cfg(feature = "roc-core")]
use std::cell::{OnceCell, RefCell};
#[cfg(not(feature = "roc-core"))]
use std::marker::PhantomData;

#[cfg(feature = "roc-core")]
use rift_core::plain::{Answers, Fact};

/// A fact a decision may ask for: remembered when asked (under `roc-core`), so the Roc core
/// is asked the same question on what the Rust decision saw.
pub(crate) struct Asked<T> {
    #[cfg(feature = "roc-core")]
    answer: OnceCell<T>,
    #[cfg(not(feature = "roc-core"))]
    answer: PhantomData<fn() -> T>,
}

impl<T: Clone> Asked<T> {
    pub(crate) fn new() -> Self {
        Asked {
            #[cfg(feature = "roc-core")]
            answer: OnceCell::new(),
            #[cfg(not(feature = "roc-core"))]
            answer: PhantomData,
        }
    }

    /// Asks the fact. A second ask asks again and keeps the first answer.
    pub(crate) fn ask(&self, fact: impl FnOnce() -> T) -> T {
        let answer = fact();
        #[cfg(feature = "roc-core")]
        let _ = self.answer.set(answer.clone());
        answer
    }

    /// The fact on plain data, as asked or not.
    #[cfg(feature = "roc-core")]
    pub(crate) fn fact<U>(self, plain: impl FnOnce(T) -> U) -> Fact<U> {
        match self.answer.into_inner() {
            Some(answer) => Fact::Asked(plain(answer)),
            None => Fact::Unasked,
        }
    }
}

/// A fact a decision may ask about keys (a window's visibility): each key asked and its first
/// answer, remembered (under `roc-core`).
pub(crate) struct AskedAbout<K, V> {
    #[cfg(feature = "roc-core")]
    answers: RefCell<Vec<(K, V)>>,
    #[cfg(not(feature = "roc-core"))]
    answers: PhantomData<fn(K) -> V>,
}

impl<K: Copy + PartialEq, V: Clone> AskedAbout<K, V> {
    pub(crate) fn new() -> Self {
        AskedAbout {
            #[cfg(feature = "roc-core")]
            answers: RefCell::new(Vec::new()),
            #[cfg(not(feature = "roc-core"))]
            answers: PhantomData,
        }
    }

    /// Asks the fact about `key`. A second ask about a key asks again and keeps the first
    /// answer.
    pub(crate) fn ask(&self, key: K, fact: impl FnOnce(K) -> V) -> V {
        let answer = fact(key);
        #[cfg(feature = "roc-core")]
        {
            let mut answers = self.answers.borrow_mut();
            if !answers.iter().any(|(asked, _)| *asked == key) {
                answers.push((key, answer.clone()));
            }
        }
        answer
    }

    /// The answers on plain data.
    #[cfg(feature = "roc-core")]
    pub(crate) fn answers<PK, PV>(
        self,
        key: impl Fn(K) -> PK,
        answer: impl Fn(V) -> PV,
    ) -> Answers<PK, PV> {
        Answers(
            self.answers
                .into_inner()
                .into_iter()
                .map(|(asked, answered)| (key(asked), answer(answered)))
                .collect(),
        )
    }
}

/// Rift's ids as the plain questions' words, one each.
#[cfg(feature = "roc-core")]
pub(crate) trait Word {
    fn word(self) -> u64;
}

#[cfg(feature = "roc-core")]
impl Word for crate::actor::app::WindowId {
    fn word(self) -> u64 { (u64::from(self.pid as u32) << 32) | u64::from(self.idx.get()) }
}

/// The window a word names (the inverse of its [`Word`]).
#[cfg(feature = "roc-core")]
pub(crate) fn window_of_word(word: u64) -> Option<crate::actor::app::WindowId> {
    let idx = std::num::NonZeroU32::new(word as u32)?;
    Some(crate::actor::app::WindowId {
        pid: (word >> 32) as u32 as i32,
        idx,
    })
}

#[cfg(feature = "roc-core")]
impl Word for crate::sys::screen::SpaceId {
    fn word(self) -> u64 { self.get() }
}

#[cfg(feature = "roc-core")]
impl Word for crate::model::VirtualWorkspaceId {
    fn word(self) -> u64 { slotmap::Key::data(&self).as_ffi() }
}

#[cfg(feature = "roc-core")]
impl Word for crate::model::window_store::ClaimOwner {
    fn word(self) -> u64 { u64::from(self.0) }
}

#[cfg(feature = "roc-core")]
impl Word for crate::sys::window_server::WindowServerId {
    fn word(self) -> u64 { u64::from(self.0) }
}

/// An app's pid as a word, sign-extended.
#[cfg(feature = "roc-core")]
impl Word for crate::actor::app::pid_t {
    fn word(self) -> u64 { i64::from(self) as u64 }
}

/// A rift value from the word the Roc core answered with: the inverse of [`Word`] (none for a
/// word no value of the type has).
#[cfg(feature = "roc-core")]
pub(crate) trait FromWord: Sized {
    fn from_word(word: u64) -> Option<Self>;
}

#[cfg(feature = "roc-core")]
impl FromWord for crate::actor::app::WindowId {
    fn from_word(word: u64) -> Option<Self> { window_of_word(word) }
}

#[cfg(feature = "roc-core")]
impl FromWord for crate::sys::screen::SpaceId {
    fn from_word(word: u64) -> Option<Self> { Some(crate::sys::screen::SpaceId::new(word)) }
}

#[cfg(feature = "roc-core")]
impl FromWord for crate::model::VirtualWorkspaceId {
    fn from_word(word: u64) -> Option<Self> { Some(slotmap::KeyData::from_ffi(word).into()) }
}

#[cfg(feature = "roc-core")]
impl FromWord for crate::sys::window_server::WindowServerId {
    fn from_word(word: u64) -> Option<Self> {
        u32::try_from(word).ok().map(crate::sys::window_server::WindowServerId)
    }
}

#[cfg(feature = "roc-core")]
impl FromWord for crate::actor::app::pid_t {
    fn from_word(word: u64) -> Option<Self> { Self::try_from(word as i64).ok() }
}

/// The window a plain window names (the inverse of [`window`]).
#[cfg(feature = "roc-core")]
pub(crate) fn window_of_plain(
    window: rift_core::plain::WindowId,
) -> Option<crate::actor::app::WindowId> {
    let idx = std::num::NonZeroU32::new(window.idx)?;
    Some(crate::actor::app::WindowId { pid: window.pid, idx })
}

/// A family of decisions the Roc core decides (under `roc-core`), with how many times its
/// Rust shadow disagreed (each a `roc-divergence:`).
#[cfg(feature = "roc-core")]
pub(crate) struct Family {
    divergences: std::sync::atomic::AtomicU64,
}

#[cfg(feature = "roc-core")]
impl Family {
    const fn new() -> Self {
        Family {
            divergences: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn divergences(&self) -> u64 {
        self.divergences.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn count(&self) {
        self.divergences.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The focus decisions (`rift_core::focus`, `Focus.roc`).
#[cfg(feature = "roc-core")]
pub(crate) static FOCUS: Family = Family::new();

/// The mode gate (`rift_core::modes`, `Modes.roc`): the verdict on each initiative.
#[cfg(feature = "roc-core")]
pub(crate) static MODE_GATE: Family = Family::new();

/// The lifecycle questions (`rift_core::lifecycle`, `Lifecycle.roc`): admission and its changes,
/// retirement, transients, misplaced and out-of-view windows, rules and their targets, a new
/// window's display.
#[cfg(feature = "roc-core")]
pub(crate) static LIFECYCLE: Family = Family::new();

/// The workspace questions (`rift_core::workspaces`, `Workspaces.roc`): the previous workspace,
/// a selector's workspace, eligibility, the next or previous workspace, whether a window is
/// emitted.
#[cfg(feature = "roc-core")]
pub(crate) static WORKSPACES: Family = Family::new();

/// The layout engine's placement questions (`rift_core::placement`, `EnginePlacement.roc`): the
/// drop's choices.
#[cfg(feature = "roc-core")]
pub(crate) static PLACEMENT: Family = Family::new();

/// The layout engine's display and departure questions (`rift_core::display_memory`,
/// `EngineDisplays.roc`): rehoming, width resyncs, departures.
#[cfg(feature = "roc-core")]
pub(crate) static DISPLAYS: Family = Family::new();

/// The layout pass's floating geometry (`rift_core::floats::choose_geometry`,
/// `EngineGeometry.roc`): a floating window's frame, a fullscreen one's, where an inactive
/// workspace's window is parked, whether a frame is parked.
#[cfg(feature = "roc-core")]
pub(crate) static GEOMETRY: Family = Family::new();

/// The layout engine's mode and restructuring questions (`rift_core::mode_switch`,
/// `EngineModes.roc`): mode switches, settings re-settling, the orientation and stack toggles.
#[cfg(feature = "roc-core")]
pub(crate) static MODES: Family = Family::new();

/// The configuration's choices (`rift_core::rules`, `EngineRules.roc`): which app rule applies.
#[cfg(feature = "roc-core")]
pub(crate) static RULES: Family = Family::new();

/// The engine's command routing (`rift_core::routing`, `EngineRoutes.roc`): which route each
/// command takes.
#[cfg(feature = "roc-core")]
pub(crate) static ROUTES: Family = Family::new();

/// The engine's event routing (`rift_core::event_routing`, `EngineEvents.roc`): what the engine
/// does with each layout event.
#[cfg(feature = "roc-core")]
pub(crate) static EVENTS: Family = Family::new();

/// The reconciler (`rift_core::RustCore` and the Roc core's `step`): every effect it decides.
#[cfg(feature = "roc-core")]
pub(crate) static RECONCILER: Family = Family::new();

/// The topology questions (`rift_core::topology`, `Topology.roc`): which events wait out an
/// unsettled topology, a Space snapshot's admission, a discovered window's Space, a display to
/// move to, the windows an app's rules apply to.
#[cfg(feature = "roc-core")]
pub(crate) static TOPOLOGY: Family = Family::new();

/// The Roc core decides (policy (a)): its answer to `question` is rift's, and the Rust answer
/// (`rust`, as words: `words`) is its shadow. Equal, the Rust value is the Roc answer's own (in
/// tests, `back` must read the Roc answer back as it).
/// Different, `family` counts it, tests fail (`roc-divergence:`), and a running Rift warns and
/// takes the Roc answer, read back by `back`; a Roc answer naming nothing `back` can rebuild
/// (an id no value of rift's has) leaves the Rust answer, with a warn. A Roc decision that read a fact Rust did not ask has no answer on the
/// facts asked: counted, a test failure, and the Rust answer stands.
#[cfg(feature = "roc-core")]
#[expect(
    clippy::too_many_arguments,
    reason = "one decision's question, answers and reading"
)]
pub(crate) fn decided<
    Q: std::fmt::Debug,
    A: PartialEq + std::fmt::Debug,
    T: PartialEq + std::fmt::Debug,
>(
    family: &Family,
    what: &str,
    facts: &[&str],
    question: &Q,
    rust: T,
    words: &A,
    roc: Result<A, rift_core::plain::Unasked>,
    back: impl FnOnce(A) -> Option<T>,
) -> T {
    decided_under(
        Report::Divergence,
        family,
        what,
        facts,
        question,
        rust,
        words,
        roc,
        back,
    )
}

/// A routing question decided by the Roc core (policy (a)), payloads attached by move: the Roc
/// core's word, the facts' payloads moved into the variant it names, is what acts. A word other
/// than the Rust core's is counted and reported; one of another kind, or one naming a variant whose
/// payload the facts do not have, leaves the Rust answer, counted too.
#[cfg(feature = "roc-core")]
pub(crate) fn filled<A: rift_core::routing::RouteAsk>(
    family: &Family,
    what: &str,
    ask: A,
    roc: A::Choice,
) -> A::Answer {
    filled_under(Report::Divergence, family, what, ask, roc)
}

#[cfg(feature = "roc-core")]
fn filled_under<A: rift_core::routing::RouteAsk>(
    report: Report,
    family: &Family,
    what: &str,
    ask: A,
    roc: A::Choice,
) -> A::Answer {
    let rust = ask.word();
    let word = A::of(roc);
    if word == Some(rust) {
        // In tests the word must fill its own facts: every ask's filling is held by the tests that
        // reach it (it runs for real on every routed command).
        #[cfg(test)]
        return ask
            .fill(rust)
            .unwrap_or_else(|_| panic!("{what}: the word fills its own facts"));
        #[cfg(not(test))]
        return ask.fill(rust).unwrap_or_else(A::answer);
    }
    family.count();
    match report {
        Report::Divergence => diverged(what, &ask.question(), &A::choice(rust), &roc),
        #[cfg(test)]
        Report::Counted => {}
    }
    match word {
        Some(word) => ask.fill(word).unwrap_or_else(|ask| {
            tracing::warn!(
                what,
                "roc-divergence: the Roc word names a route the facts cannot fill; the Rust answer \
                 stands"
            );
            ask.answer()
        }),
        None => {
            tracing::warn!(
                what,
                "roc-divergence: the Roc answer is of another kind; the Rust answer stands"
            );
            ask.answer()
        }
    }
}

/// How [`decided_under`] reports a difference: as a divergence (a test failure, a warn in a
/// running Rift), or only counted (the tests of the running Rift's path).
#[cfg(feature = "roc-core")]
#[derive(Clone, Copy)]
pub(crate) enum Report {
    Divergence,
    #[cfg(test)]
    Counted,
}

#[cfg(feature = "roc-core")]
#[expect(
    clippy::too_many_arguments,
    reason = "one decision's question, answers and reading"
)]
fn decided_under<
    Q: std::fmt::Debug,
    A: PartialEq + std::fmt::Debug,
    T: PartialEq + std::fmt::Debug,
>(
    report: Report,
    family: &Family,
    what: &str,
    facts: &[&str],
    question: &Q,
    rust: T,
    words: &A,
    roc: Result<A, rift_core::plain::Unasked>,
    back: impl FnOnce(A) -> Option<T>,
) -> T {
    match roc {
        // In tests, the answer read back is the Rust value itself: every site's reading is
        // held by the tests that reach it (it runs for real only on a difference).
        #[cfg(test)]
        Ok(roc) if roc == *words => {
            assert_eq!(
                back(roc).as_ref(),
                Some(&rust),
                "{what}: the Roc answer read back"
            );
            rust
        }
        #[cfg(not(test))]
        Ok(roc) if roc == *words => rust,
        Ok(roc) => {
            family.count();
            match report {
                Report::Divergence => diverged(what, question, words, &roc),
                #[cfg(test)]
                Report::Counted => {}
            }
            match back(roc) {
                Some(answer) => answer,
                None => {
                    tracing::warn!(
                        what,
                        "roc-divergence: the Roc answer names nothing rift holds; the Rust answer \
                         stands"
                    );
                    rust
                }
            }
        }
        Err(rift_core::plain::Unasked { fact }) => {
            family.count();
            match report {
                Report::Divergence => {
                    let fact = usize::try_from(fact).ok().and_then(|fact| facts.get(fact));
                    unasked(what, fact.copied().unwrap_or("(not one of its facts)"), question);
                }
                #[cfg(test)]
                Report::Counted => {}
            }
            rust
        }
    }
}

/// An admission change without its window, as `net`'s question carries it (`net` does not
/// read the window).
#[cfg(feature = "roc-core")]
pub(crate) fn window_free(
    change: Option<rift_core::lifecycle::Transition<crate::actor::app::WindowId>>,
) -> Option<rift_core::lifecycle::Change> {
    use rift_core::lifecycle::{Change, Transition};
    change.map(|change| match change {
        Transition::Admitted(_) => Change::Admitted,
        Transition::Suspended(_, why) => Change::Suspended(why),
    })
}

/// An admission change for `window` (the inverse of [`window_free`] for a change about it).
#[cfg(feature = "roc-core")]
pub(crate) fn with_window(
    change: Option<rift_core::lifecycle::Change>,
    window: crate::actor::app::WindowId,
) -> Option<rift_core::lifecycle::Transition<crate::actor::app::WindowId>> {
    use rift_core::lifecycle::{Change, Transition};
    change.map(|change| match change {
        Change::Admitted => Transition::Admitted(window),
        Change::Suspended(why) => Transition::Suspended(window, why),
    })
}

/// A point, as the plain questions carry it.
#[cfg(feature = "roc-core")]
pub(crate) fn point(point: objc2_core_foundation::CGPoint) -> rift_core::plain::Point {
    rift_core::plain::Point { x: point.x, y: point.y }
}

/// A window with its app, as the plain questions carry it.
#[cfg(feature = "roc-core")]
pub(crate) fn window(window: crate::actor::app::WindowId) -> rift_core::plain::WindowId {
    rift_core::plain::WindowId {
        pid: window.pid,
        idx: window.idx.get(),
    }
}

/// The Roc core read a fact the Rust decision did not ask: they decide in different orders.
#[cfg(feature = "roc-core")]
fn unasked(what: &str, fact: &str, question: &impl std::fmt::Debug) {
    #[cfg(test)]
    panic!("roc-divergence: {what} read a fact Rust didn't ask: {fact} {question:?}");
    #[cfg(not(test))]
    tracing::warn!(
        what,
        fact,
        ?question,
        "roc-divergence: the Roc core read a fact Rust didn't ask"
    );
}

/// The Roc core and its Rust shadow disagree on `what`.
#[cfg(feature = "roc-core")]
pub(crate) fn diverged(
    what: &str,
    question: &impl std::fmt::Debug,
    rust: &impl std::fmt::Debug,
    roc: &impl std::fmt::Debug,
) {
    #[cfg(test)]
    panic!("roc-divergence: {what} {question:?}: rust {rust:?}, roc {roc:?}");
    #[cfg(not(test))]
    tracing::warn!(
        what,
        ?question,
        ?rust,
        ?roc,
        "roc-divergence: the Roc core and its Rust shadow disagree"
    );
}

#[cfg(all(test, feature = "roc-core"))]
mod tests {
    use super::{Family, FromWord, Report, Word, decided_under, window, window_of_plain};

    /// Every id a decided answer names reads back as the value it was asked as.
    #[test]
    fn an_answer_word_reads_back_as_its_value() {
        use crate::actor::app::WindowId;
        use crate::model::VirtualWorkspaceId;
        use crate::sys::screen::SpaceId;
        use crate::sys::window_server::WindowServerId;
        fn round<T: Word + FromWord + Copy + PartialEq + std::fmt::Debug>(value: T) {
            assert_eq!(T::from_word(value.word()), Some(value));
        }
        round(WindowId::new(7, 3));
        round(WindowId::new(-1, 1));
        round(SpaceId::new(1 << 40));
        let mut workspaces = slotmap::SlotMap::<VirtualWorkspaceId, ()>::with_key();
        let first = workspaces.insert(());
        workspaces.remove(first);
        round(workspaces.insert(()));
        round(WindowServerId(4242));
        round::<crate::actor::app::pid_t>(-5);
        let held = WindowId::new(12, 9);
        assert_eq!(window_of_plain(window(held)), Some(held));
        assert_eq!(WindowServerId::from_word(1 << 33), None);
    }

    /// In a running Rift the Roc answer is rift's: a different one is taken (read back) and
    /// counted; one naming nothing rift holds, or a decision that read a fact Rust did not ask,
    /// leaves the Rust answer, counted too.
    #[test]
    fn a_decided_answer_is_the_roc_cores_and_each_difference_is_counted() {
        let family = Family::new();
        let decide = |roc: Result<u64, rift_core::plain::Unasked>| {
            decided_under(
                Report::Counted,
                &family,
                "test",
                &["fact"],
                &(),
                1_u32,
                &1_u64,
                roc,
                |word| u32::try_from(word).ok(),
            )
        };
        assert_eq!(decide(Ok(1)), 1);
        assert_eq!(family.divergences(), 0);
        assert_eq!(decide(Ok(2)), 2, "the Roc answer, read back");
        assert_eq!(family.divergences(), 1);
        assert_eq!(decide(Ok(1 << 40)), 1, "nothing to read back: the Rust answer");
        assert_eq!(family.divergences(), 2);
        assert_eq!(decide(Err(rift_core::plain::Unasked { fact: 0 })), 1);
        assert_eq!(family.divergences(), 3);
    }

    /// A routing word is the Roc core's: a different one acts, its payload moved in (a refusal
    /// where Rust acts is what happens), and is counted; one the facts cannot fill (an acting
    /// route with no layout found), or one of another kind, leaves the Rust answer, counted too.
    #[test]
    fn a_routing_word_is_the_roc_cores_filled_with_the_facts_payloads() {
        use rift_core::routing::{
            Focus, Place, Placeless, Resize, ResizeAsk, RouteChoice, TiledRefusal,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let ask = |place| ResizeAsk {
            focus: Focus::Tiled(1u32),
            place,
        };
        let route = |ask, roc| filled_under(Report::Counted, &family, "test", ask, roc);
        // Rust acts; Roc refuses: the refusal acts.
        let why = TiledRefusal::FocusIsFloating;
        assert_eq!(
            route(
                ask(Place::Layout('L')),
                RouteChoice::Resize(Resize::Refused(why))
            ),
            Resize::Refused(why)
        );
        assert_eq!(family.divergences(), 1);
        // The same word: Roc's, filled, and nothing counted.
        assert_eq!(
            route(ask(Place::Layout('L')), RouteChoice::Resize(Resize::Resize(()))),
            Resize::Resize('L')
        );
        assert_eq!(family.divergences(), 1);
        // Rust refuses (no layout); Roc acts: no layout to move in, so the Rust answer stands.
        assert_eq!(
            route(
                ask(Place::NoCommandSpace),
                RouteChoice::Resize(Resize::Resize(()))
            ),
            Resize::Refused(TiledRefusal::Placeless(Placeless::NoCommandSpace))
        );
        assert_eq!(family.divergences(), 2);
        // Another kind: the Rust answer stands.
        assert_eq!(
            route(
                ask(Place::Layout('L')),
                RouteChoice::Placed(rift_core::routing::Placed::Act(()))
            ),
            Resize::Resize('L')
        );
        assert_eq!(family.divergences(), 3);
    }

    /// The workspace commands' words are the Roc core's too: a stay where Rust switches is what
    /// happens, counted; a relocation onto the window's own workspace names workspaces the facts
    /// do not hold apart, so the Rust refusal stands, counted.
    #[test]
    fn a_workspace_routing_word_is_the_roc_cores() {
        use rift_core::routing::{
            Move, MoveAsk, MoveFacts, MoveRefusal, RouteChoice, Step, StepAsk, StepFacts, Which,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let step = StepAsk(StepFacts::From { current: 1u8, target: Some(2) });
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                step,
                RouteChoice::Step(Step::Stay)
            ),
            Step::Stay
        );
        assert_eq!(family.divergences(), 1);
        let there = MoveAsk(MoveFacts::Resolved {
            window: 'w',
            from: 1u8,
            on: 'S',
            to: Some(1),
        });
        let relocate = Move::Relocate {
            window: (),
            from: Which::Current,
            on: (),
            to: Which::Other,
        };
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                there,
                RouteChoice::Move(relocate)
            ),
            Move::Refused(MoveRefusal::AlreadyThere)
        );
        assert_eq!(family.divergences(), 2);
    }

    /// The event routing's words are the Roc core's too: a claim the Rust core lets through, held
    /// by Roc, is what happens (the event ignored), counted; Roc naming the window's workspace's
    /// Space where none is known leaves the Rust answer, counted.
    #[test]
    fn an_event_routing_word_is_the_roc_cores() {
        use rift_core::event_routing::{
            AddedAsk, AddedSpace, ClaimState, EventRouteChoice, Gate, GateAsk, Home, Subject,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let free = GateAsk(Subject::Window(ClaimState::Free));
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                free,
                EventRouteChoice::Gate(Gate::ClaimHeld)
            ),
            Gate::ClaimHeld
        );
        assert_eq!(family.divergences(), 1);
        let unknown = AddedAsk {
            reported: 4u8,
            home: Home::Unknown,
        };
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                unknown,
                EventRouteChoice::Added(AddedSpace::Home)
            ),
            4
        );
        assert_eq!(family.divergences(), 2);
    }

    /// The observed window's rule focus is the Roc core's too: a commit where Rust defers is what
    /// happens, the window moved in, counted; a commit with no request has no window to move in,
    /// so the Rust answer stands, counted.
    #[test]
    fn a_rule_focus_word_is_the_roc_cores() {
        use rift_core::event_routing::{
            EventRouteChoice, LayoutChange, RuleFocus, RuleFocusAsk, RuleFocusRoute, Showing,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let hidden = RuleFocusAsk {
            focus: RuleFocus::Requested(('w', 3u8, Showing::Another)),
            change: LayoutChange::Unchanged,
        };
        let commit = EventRouteChoice::RuleFocus(RuleFocusRoute::Commit(()));
        assert_eq!(
            filled_under(Report::Counted, &family, "test", hidden, commit),
            RuleFocusRoute::Commit('w')
        );
        assert_eq!(family.divergences(), 1);
        let none = RuleFocusAsk::<char, u8> {
            focus: RuleFocus::NoRequest,
            change: LayoutChange::Changed,
        };
        assert_eq!(
            filled_under(Report::Counted, &family, "test", none, commit),
            RuleFocusRoute::Changed
        );
        assert_eq!(family.divergences(), 2);
    }

    /// Directional focus and removal's words are the Roc core's too: a give-up where Rust enters
    /// the neighbour, a scrub where Rust names the window's tree, a recorded-tiled focus where
    /// Rust records it floating are what happen, counted; a word whose window the facts do not
    /// have (a landing with nothing landed, a fallback to no tiled window, entering no layout,
    /// a tree with no known workspace) leaves the Rust answer, counted.
    #[test]
    fn an_e1i_word_is_the_roc_cores() {
        use rift_core::event_routing::{
            Assignment, EventRouteChoice, MembershipAsk, MembershipRemoval,
        };
        use rift_core::focus::{
            Directional, FloatingFocus, Neighbour, NeighbourRoute, Recorded, Undo,
        };
        use rift_core::routing::{
            BelongingAsk, DirectionalAsk, FloatingFocusAsk, NeighbourAsk, RouteChoice,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        // Acts.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                NeighbourAsk(Neighbour::Layout('L')),
                RouteChoice::Neighbour(NeighbourRoute::GiveUp)
            ),
            NeighbourRoute::GiveUp
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                MembershipAsk(Assignment::Known { workspace: 1u8, space: 'S' }),
                EventRouteChoice::Membership(MembershipRemoval::ScrubAll)
            ),
            MembershipRemoval::ScrubAll
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                BelongingAsk { window: 7u32, floating: true },
                RouteChoice::Belonging(Recorded::Tiled(()))
            ),
            Recorded::Tiled(7)
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                DirectionalAsk {
                    landed: Some(4u32),
                    previous: Some(1)
                },
                RouteChoice::Directional(Directional::Missed(Undo::Reselect(())))
            ),
            Directional::Missed(Undo::Reselect(1))
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                FloatingFocusAsk {
                    cycled: Some(3u32),
                    tiled: vec![1, 2]
                },
                RouteChoice::FloatingFocus(FloatingFocus::Tiled { window: (), raise: () })
            ),
            FloatingFocus::Tiled { window: 1, raise: vec![1, 2] }
        );
        assert_eq!(family.divergences(), 5);
        // Unfillable: the Rust answer stands.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                DirectionalAsk::<u32> { landed: None, previous: None },
                RouteChoice::Directional(Directional::Landed(()))
            ),
            Directional::Missed(Undo::NothingSelected)
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                FloatingFocusAsk::<u32> { cycled: None, tiled: vec![] },
                RouteChoice::FloatingFocus(FloatingFocus::Tiled { window: (), raise: () })
            ),
            FloatingFocus::Nowhere
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                NeighbourAsk(Neighbour::<char>::NoLayout),
                RouteChoice::Neighbour(NeighbourRoute::Enter(()))
            ),
            NeighbourRoute::GiveUp
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                MembershipAsk(Assignment::<u8, char>::Unknown),
                EventRouteChoice::Membership(MembershipRemoval::FromItsTree {
                    workspace: (),
                    space: ()
                })
            ),
            MembershipRemoval::ScrubAll
        );
        assert_eq!(family.divergences(), 9);
    }

    /// The command bodies' words are the Roc core's too: a refused unfloat where Rust rejoins,
    /// a frame left as is where Rust stores it, a snapshot kept where Rust forgets it, and a
    /// cleared geometry where Rust clears none are what happen, counted; a word naming a payload the
    /// facts do not have (a tree with no layout, a stored frame with no facts for it, a save with no
    /// frame, an edge with no excess, a clear with no focus) leaves the Rust answer, counted.
    #[test]
    fn an_e1j_word_is_the_roc_cores() {
        use rift_core::routing::{
            FloatFacts, FloatOptions, Floated, FloatedAsk, Focus, FrameHome, GeometryClear,
            GeometryClearAsk, Rejoin, RejoinAsk, RejoinRefusal, Requested, Rotated, RotatedAsk,
            RouteChoice, SavedFrame, SavedFrameAsk, StripScroll, StripScrollAsk, UnfloatFacts,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let route = |ask, roc| filled_under(Report::Counted, &family, "test", ask, roc);
        let custom = |frame| FloatFacts::Assigned {
            workspace: 1u8,
            options: FloatOptions::Custom,
            frame,
        };
        // Acts.
        assert_eq!(
            route(
                RejoinAsk(UnfloatFacts::Laid { workspace: 1u8, layout: 'L' }),
                RouteChoice::Rejoin(Rejoin::Refused(RejoinRefusal::WorkspaceHasNoLayout))
            ),
            Rejoin::Refused(RejoinRefusal::WorkspaceHasNoLayout)
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                FloatedAsk(custom(Some('F'))),
                RouteChoice::Floated(Floated::LeaveTree {
                    workspace: (),
                    frame: Requested::AsIs
                })
            ),
            Floated::LeaveTree {
                workspace: 1,
                frame: Requested::AsIs
            }
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                RotatedAsk { workspace: 1u8, changed: true },
                RouteChoice::Rotated(Rotated::Kept)
            ),
            Rotated::Kept
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                GeometryClearAsk(Focus::Floating(7u32)),
                RouteChoice::GeometryClear(GeometryClear::Nothing)
            ),
            GeometryClear::Nothing
        );
        assert_eq!(family.divergences(), 4);
        // Unfillable: the Rust answer stands.
        assert_eq!(
            route(
                RejoinAsk(UnfloatFacts::Unlaid),
                RouteChoice::Rejoin(Rejoin::Tree { workspace: (), layout: () })
            ),
            Rejoin::Refused(RejoinRefusal::WorkspaceHasNoLayout)
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                FloatedAsk(custom(None::<char>)),
                RouteChoice::Floated(Floated::LeaveTree {
                    workspace: (),
                    frame: Requested::Store(())
                })
            ),
            Floated::LeaveTree {
                workspace: 1,
                frame: Requested::AsIs
            }
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                SavedFrameAsk {
                    home: FrameHome::Workspace(1u8),
                    frame: None::<char>
                },
                RouteChoice::SavedFrame(SavedFrame::Save { workspace: (), frame: () })
            ),
            SavedFrame::Unsaved
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                StripScrollAsk(None::<char>),
                RouteChoice::StripScroll(StripScroll::AtEdge(()))
            ),
            StripScroll::Reset
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                GeometryClearAsk(Focus::<u32>::Unfocused),
                RouteChoice::GeometryClear(GeometryClear::Clear(()))
            ),
            GeometryClear::Nothing
        );
        assert_eq!(family.divergences(), 9);
    }

    /// E1k's words are the Roc core's too: a refused activation where Rust shows, a Global repair
    /// where Rust shows the first workspace, a window staying where Rust relocates it, and a kept
    /// selection let go are what happen, counted; a word naming a payload the facts do not have (the
    /// first workspace of a Space with none, a relocation from no source, a selection the layout no
    /// longer holds) leaves the Rust answer, counted.
    #[test]
    fn an_e1k_word_is_the_roc_cores() {
        use rift_core::event_routing::{
            EventRouteChoice, Kept, ObservedSource, ObservedSourceAsk, Reselect, ReselectAsk,
        };
        use rift_core::routing::{ActivateAsk, InitialAsk, RouteChoice};
        use rift_core::workspaces::{
            Activate, ActivateRefusal, Defaults, GlobalRepair, Initial, InitialFacts,
        };

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let defaults = Defaults { count: 3, default: 1, max: 10 };
        // Acts.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                ActivateAsk { home: Some(1u8), space: 1 },
                RouteChoice::Activate(Activate::Refused(ActivateRefusal::Foreign))
            ),
            Activate::Refused(ActivateRefusal::Foreign)
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                InitialAsk {
                    facts: InitialFacts::Unshown {
                        first: Some(7u8),
                        repair: GlobalRepair::Available
                    },
                    defaults
                },
                RouteChoice::Initial(Initial::RepairGlobal)
            ),
            Initial::RepairGlobal
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                ObservedSourceAsk { source: Some(2u8), target: 1 },
                EventRouteChoice::Observed(ObservedSource::Here)
            ),
            ObservedSource::Here
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                ReselectAsk(Kept::Held { window: 'w', layout: 'L' }),
                EventRouteChoice::Reselect(Reselect::Nothing)
            ),
            Reselect::Nothing
        );
        assert_eq!(family.divergences(), 4);
        // The same word: the first workspace is the facts' own, nothing counted.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                InitialAsk {
                    facts: InitialFacts::Unshown {
                        first: Some(7u8),
                        repair: GlobalRepair::Available
                    },
                    defaults
                },
                RouteChoice::Initial(Initial::ShowFirst(()))
            ),
            Initial::ShowFirst(7)
        );
        assert_eq!(family.divergences(), 4);
        // Unfillable: the Rust answer stands.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                InitialAsk {
                    facts: InitialFacts::<u8>::Unshown {
                        first: None,
                        repair: GlobalRepair::Unavailable
                    },
                    defaults
                },
                RouteChoice::Initial(Initial::ShowFirst(()))
            ),
            Initial::CreateDefaults { count: 3, selected: 1 }
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                ObservedSourceAsk { source: None::<u8>, target: 1 },
                EventRouteChoice::Observed(ObservedSource::Elsewhere(()))
            ),
            ObservedSource::Discovered
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                ReselectAsk(Kept::<char, char>::Gone),
                EventRouteChoice::Reselect(Reselect::Select { window: (), layout: () })
            ),
            Reselect::Nothing
        );
        assert_eq!(family.divergences(), 7);
    }

    /// E1l's words are the Roc core's too: no window where Rust moves the focused one, every
    /// floating window raised where Rust leaves the focus out, and a refused recording where Rust
    /// records are what happen, counted; a word naming a payload the facts lack (a window when
    /// nothing is focused, a focus to leave out when there is none, a record with no landing) leaves
    /// the Rust answer, counted.
    #[test]
    fn an_e1l_word_is_the_roc_cores() {
        use rift_core::event_routing::{EventRouteChoice, RecordingAsk};
        use rift_core::evictions::{Landed, Recorded, Recording, RecordingRefusal, Source};
        use rift_core::focus::Beneath;
        use rift_core::routing::{Asked, BeneathAsk, Moving, MovingAsk, RouteChoice};

        use super::{Family, Report, filled_under};
        let family = Family::new();
        let landed = || {
            Some(Landed {
                workspace: 9u8,
                display: Some('R'),
            })
        };
        let known = || Source::Listed { ordinal: 2, display: Some('L') };
        // Acts.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                MovingAsk(Asked::Focus(Some(4u32))),
                RouteChoice::Moving(Moving::NothingFocused)
            ),
            Moving::NothingFocused
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                BeneathAsk {
                    floating: vec![1u32, 2, 3],
                    focus: Some(2)
                },
                RouteChoice::Beneath(Beneath::All)
            ),
            vec![1, 2, 3]
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                RecordingAsk {
                    landed: landed(),
                    source: known()
                },
                EventRouteChoice::Recording(Recorded::Refused(RecordingRefusal::SourceUnlisted))
            ),
            Recording::Refused(RecordingRefusal::SourceUnlisted)
        );
        assert_eq!(family.divergences(), 3);
        // Unfillable: the Rust answer stands.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                MovingAsk(Asked::Focus(None::<u32>)),
                RouteChoice::Moving(Moving::Window(()))
            ),
            Moving::NothingFocused
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                BeneathAsk {
                    floating: vec![1u32, 2],
                    focus: None
                },
                RouteChoice::Beneath(Beneath::LeaveOutFocus)
            ),
            vec![1, 2]
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                RecordingAsk {
                    landed: None::<Landed<u8, char>>,
                    source: known()
                },
                EventRouteChoice::Recording(Recorded::Record)
            ),
            Recording::Refused(RecordingRefusal::Unassigned)
        );
        assert_eq!(family.divergences(), 6);
        // The same word: the facts' own, nothing counted.
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                BeneathAsk {
                    floating: vec![1u32, 2, 3],
                    focus: Some(2)
                },
                RouteChoice::Beneath(Beneath::LeaveOutFocus)
            ),
            vec![1, 3]
        );
        assert_eq!(
            filled_under(
                Report::Counted,
                &family,
                "test",
                RecordingAsk {
                    landed: landed(),
                    source: known()
                },
                EventRouteChoice::Recording(Recorded::Record)
            ),
            Recording::Record {
                from: 'L',
                ordinal: 2,
                landed: Landed {
                    workspace: 9,
                    display: Some('R')
                }
            }
        );
        assert_eq!(family.divergences(), 6);
    }

    /// The rule selection is the Roc core's: another matching rule is what applies, counted; a
    /// rule the window does not match, or no such rule, leaves the Rust answer, counted.
    #[test]
    fn a_rule_selection_is_the_roc_cores() {
        use rift_core::rules::{
            Fallback, Match, MatchedOn, Observation, RulesAsk, RulesChoice, SelectAsk, Selection,
        };

        use super::{Family, Report, decided_under};
        let family = Family::new();
        let other = Match::Matched {
            specificity: 1,
            on: MatchedOn::Other,
        };
        let title = Match::Matched {
            specificity: 2,
            on: MatchedOn::Title,
        };
        let ask = SelectAsk {
            candidates: vec![other, Match::Unmatched, title],
            observation: Observation::Discovery,
        };
        let rule = |position| Selection::Rule {
            position,
            fallback: Fallback::AsIs,
        };
        let decide = |roc: Selection| {
            let rust = ask.answer();
            decided_under(
                Report::Counted,
                &family,
                "test",
                &[],
                &ask.question(),
                rust,
                &SelectAsk::choice(rust),
                Ok(RulesChoice::Select(roc)),
                |roc| ask.of(roc),
            )
        };
        assert_eq!(decide(rule(2)), rule(2), "the same: nothing counted");
        assert_eq!(family.divergences(), 0);
        assert_eq!(decide(rule(0)), rule(0), "another matching rule applies");
        assert_eq!(family.divergences(), 1);
        assert_eq!(decide(rule(1)), rule(2), "an unmatched rule: the Rust answer");
        assert_eq!(decide(rule(9)), rule(2), "no such rule: the Rust answer");
        assert_eq!(family.divergences(), 3);
    }

    /// The configuration's other choices are the Roc core's too: another layout mode, and On
    /// where Rust waits on low power, are what happen, counted (and On is finished without asking
    /// the low-power fact); a display rule the facts cannot hold (one naming no displays) leaves
    /// the Rust answer, counted.
    #[test]
    fn a_config_word_is_the_roc_cores() {
        use rift_core::mode_switch::Mode;
        use rift_core::rules::{
            Animate, Animates, AnimatesAsk, DisplayAsk, DisplayRule, Layout, LayoutAsk, Names,
            RuleMatch, RulesAsk, RulesChoice, finish_animates,
        };

        use super::{Family, Report, decided_under};
        let family = Family::new();
        fn decide<A: RulesAsk>(family: &Family, ask: &A, roc: RulesChoice) -> A::Answer {
            let rust = ask.answer();
            decided_under(
                Report::Counted,
                family,
                "test",
                &[],
                &ask.question(),
                rust,
                &A::choice(rust),
                Ok(roc),
                |roc| ask.of(roc),
            )
        }
        let layout = LayoutAsk {
            candidates: vec![RuleMatch::Matched(Layout::Set(Mode::Bsp))],
            default: Mode::Traditional,
        };
        assert_eq!(
            decide(&family, &layout, RulesChoice::Layout(Mode::Scrolling)),
            Mode::Scrolling
        );
        assert_eq!(family.divergences(), 1);
        let animates = AnimatesAsk {
            animate: Animate::Global,
            global: true,
        };
        assert_eq!(animates.answer(), Animates::UnlessLowPower);
        let word = decide(&family, &animates, RulesChoice::Animates(Animates::On));
        assert_eq!(word, Animates::On, "Roc's On acts");
        assert_eq!(family.divergences(), 2);
        assert!(finish_animates(word, || panic!("low power asked on On")));
        let display = DisplayAsk {
            candidates: vec![
                RuleMatch::Matched(Names::Displays),
                RuleMatch::Matched(Names::Nothing),
            ],
        };
        assert_eq!(
            decide(&family, &display, RulesChoice::Display(DisplayRule::Rule(1))),
            DisplayRule::Rule(0),
            "a rule naming no displays: the Rust answer"
        );
        assert_eq!(family.divergences(), 3);
    }

    /// A rule's frame and focus are the Roc core's: a Roc resize where Rust places a floating
    /// rule names a request the facts do not hold, so the Rust answer stands, counted; a Roc focus
    /// where Rust leaves it (no transition) is what happens, counted.
    #[test]
    fn a_rule_frame_word_is_the_roc_cores() {
        use rift_core::placement::{FrameFacts, Named, PlaceAsk, RuleFrame, RuleFrameAsk};
        use rift_core::rules::{Focus, FocusTransitionAsk, RulesAsk, RulesChoice};

        use super::{Family, Report, decided_under};
        let family = Family::new();
        let frame = RuleFrameAsk(FrameFacts::<char, char>::Floating(Named::Named('p')));
        let rust = PlaceAsk::<u32, u32>::answer(&frame);
        assert_eq!(rust, RuleFrame::Place('p'));
        let decided = decided_under(
            Report::Counted,
            &family,
            "test",
            &[],
            &PlaceAsk::<u32, u32>::question(&frame),
            rust,
            &<RuleFrameAsk<char, char> as PlaceAsk<u32, u32>>::choice(&rust),
            Ok(rift_core::placement::PlaceChoice::<u32, u32>::RuleFrame(
                RuleFrame::Resize(()),
            )),
            |roc| PlaceAsk::<u32, u32>::of(&frame, roc),
        );
        assert_eq!(
            decided,
            RuleFrame::Place('p'),
            "no resize to fill: the Rust answer"
        );
        assert_eq!(family.divergences(), 1);
        let focus = FocusTransitionAsk {
            focus: Focus::Take,
            workspace_changed: false,
            floating_changed: false,
        };
        let rust = focus.answer();
        assert_eq!(rust, Focus::Leave);
        let decided = decided_under(
            Report::Counted,
            &family,
            "test",
            &[],
            &focus.question(),
            rust,
            &FocusTransitionAsk::choice(rust),
            Ok(RulesChoice::Focus(Focus::Take)),
            |roc| focus.of(roc),
        );
        assert_eq!(decided, Focus::Take, "Roc's focus acts");
        assert_eq!(family.divergences(), 2);
    }

    use rift_core::focus::plain::Desktop;
    use rift_core::lifecycle::WorkspaceMode;
    use rift_core::plain::Fact;
    use rift_core::workspaces::plain::PreviousQuestion;

    use super::decided;

    fn question() -> PreviousQuestion {
        PreviousQuestion {
            mode: WorkspaceMode::Global,
            space: 10,
            visible: vec![10, 20],
            last: Some(3),
            on: Fact::Asked(Some(20)),
        }
    }

    #[test]
    fn an_answer_both_cores_give_passes() {
        let question = question();
        let roc = rift_core_roc::workspaces::previous(question.clone());
        let rust = question.answer().expect("the facts it asks");
        let family = Family::new();
        let answer = decided(
            &family,
            "previous",
            PreviousQuestion::FACTS,
            &question,
            rust,
            &rust,
            roc,
            Some,
        );
        assert_eq!((answer, family.divergences()), (rust, 0));
    }

    #[test]
    #[should_panic(expected = "roc-divergence: previous")]
    fn a_different_answer_is_a_divergence() {
        let question = question();
        let roc = rift_core_roc::workspaces::previous(question.clone());
        decided(
            &Family::new(),
            "previous",
            PreviousQuestion::FACTS,
            &question,
            None,
            &None,
            roc,
            Some,
        );
    }

    #[test]
    #[should_panic(
        expected = "roc-divergence: focuses_desktop read a fact Rust didn't ask: workspace_empty"
    )]
    fn reading_a_fact_rust_did_not_ask_is_a_divergence() {
        // An active Space: the decision asks whether its workspace is empty, which this
        // question says the Rust decision never asked.
        let question = Desktop {
            active: true,
            workspace_empty: Fact::Unasked,
        };
        let roc = rift_core_roc::focus::focuses_desktop(question);
        decided(
            &Family::new(),
            "focuses_desktop",
            Desktop::FACTS,
            &question,
            false,
            &false,
            roc,
            Some,
        );
    }
}
