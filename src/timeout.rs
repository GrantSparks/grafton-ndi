//! The one rule for SDK timeouts, and the budget that a call's waits share.
//!
//! The SDK takes every wait as a `uint32_t` count of milliseconds. A finite
//! [`Duration`] is rounded up to whole milliseconds, so that only
//! [`Duration::ZERO`] becomes a non-blocking poll, and it may not exceed
//! [`MAX_TIMEOUT`]. A call that waits more than once, for a lock and then for
//! the SDK or in a retry loop, starts one [`Deadline`] from its caller's
//! timeout and takes every wait from what is left of it.

use std::{
    cell::Cell,
    ops::ControlFlow,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crate::{Error, Result, MAX_TIMEOUT};

/// The longest cancellable native wait. Receivers also use this bound to
/// observe pending notifications between attempts.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(100);

mod stop_sealed {
    pub trait Sealed {}
    impl Sealed for super::NeverStop {}
    impl Sealed for &std::sync::atomic::AtomicBool {}
    impl<B> Sealed for &super::Checkpoint<'_, B> {}
}

/// Whether a wait may begin another attempt. Checked only between attempts,
/// so a delivered frame is always guarded and processed before cancellation.
pub(crate) trait Stop: stop_sealed::Sealed + Copy {
    /// Whether the caller can request cancellation while a wait is running.
    const CAN_STOP: bool;
    /// A callback needs the native change-feed leader to step down first.
    const HAS_CALLBACK: bool = false;
    type Stopped;
    /// A passive observation, safe even under an internal lock.
    fn check(&self) -> std::result::Result<(), Self::Stopped>;
    /// May run application code. Call only between attempts after releasing
    /// every guard, including any native waiter role.
    fn checkpoint(&self) -> std::result::Result<(), Self::Stopped> {
        self.check()
    }
    fn is_stopped(&self) -> bool {
        self.check().is_err()
    }
}

/// Synchronous waits with a caller-supplied interruption checkpoint.
///
/// The callback runs on the calling thread between bounded attempts, outside
/// native locks and media borrows. Return [`ControlFlow::Continue`] to spend
/// the rest of the original deadline or [`ControlFlow::Break`] to return
/// your own interruption value. The outer [`Result`] reports NDI errors.
///
/// An immediate poll needs no callback. A native attempt can wait up to
/// 100 ms. An in-flight call, validation or copy runs to completion, so a
/// successfully delivered item can win a race with an interrupt.
///
/// ```no_run
/// use grafton_ndi::{Interruptible, Receiver};
/// use std::{ops::ControlFlow, time::Duration};
/// # fn example(receiver: &Receiver, cancelled: &std::sync::atomic::AtomicBool) -> grafton_ndi::Result<()> {
/// let check = || if cancelled.load(std::sync::atomic::Ordering::Acquire) {
///     ControlFlow::Break(())
/// } else {
///     ControlFlow::Continue(())
/// };
/// match Interruptible::new(receiver, &check).capture_video(Duration::from_secs(5))? {
///     ControlFlow::Continue(Some(_frame)) => println!("received a frame"),
///     ControlFlow::Continue(None) => println!("timed out"),
///     ControlFlow::Break(()) => println!("interrupted"),
/// }
/// # Ok(())
/// # }
/// ```
pub struct Interruptible<'a, T, B> {
    pub(crate) owner: &'a T,
    pub(crate) checkpoint: Checkpoint<'a, B>,
}

impl<T: std::fmt::Debug, B> std::fmt::Debug for Interruptible<'_, T, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Interruptible")
            .field("owner", self.owner)
            .finish_non_exhaustive()
    }
}

impl<'a, T, B> Interruptible<'a, T, B> {
    /// Borrow a receiver, finder or sender and the callback for its waits.
    pub fn new(owner: &'a T, checkpoint: &'a dyn Fn() -> ControlFlow<B>) -> Self {
        Self {
            owner,
            checkpoint: Checkpoint(checkpoint),
        }
    }

    // Capture and connection waits use None for both cancellation and
    // timeout internally. Retain the caller's break value for this call only.
    pub(crate) fn wait<R>(
        &self,
        timeout: Duration,
        work: impl FnOnce(&T, Deadline, &Checkpoint<'_, ()>) -> Result<Option<R>>,
    ) -> Result<ControlFlow<B, Option<R>>> {
        let deadline = Deadline::after(timeout)?;
        let interrupted = Cell::new(None);
        let check = || (self.checkpoint.0)().map_break(|value| interrupted.set(Some(value)));
        let item = work(self.owner, deadline, &Checkpoint(&check))?;
        Ok(match interrupted.into_inner() {
            Some(value) => ControlFlow::Break(value),
            None => ControlFlow::Continue(item),
        })
    }
}

pub(crate) struct Checkpoint<'a, B>(&'a dyn Fn() -> ControlFlow<B>);

impl<B> Stop for &Checkpoint<'_, B> {
    const CAN_STOP: bool = true;
    const HAS_CALLBACK: bool = true;
    type Stopped = B;

    fn check(&self) -> std::result::Result<(), B> {
        Ok(())
    }

    fn checkpoint(&self) -> std::result::Result<(), B> {
        match (self.0)() {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(value) => Err(value),
        }
    }
}

/// Synchronous waits have no cancellation state or atomic loads.
#[derive(Clone, Copy)]
pub(crate) struct NeverStop;
impl Stop for NeverStop {
    const CAN_STOP: bool = false;
    type Stopped = std::convert::Infallible;
    fn check(&self) -> std::result::Result<(), Self::Stopped> {
        Ok(())
    }
}
impl Stop for &AtomicBool {
    const CAN_STOP: bool = true;
    type Stopped = Stopped;
    fn check(&self) -> std::result::Result<(), Self::Stopped> {
        if self.load(Ordering::Acquire) {
            Err(Stopped)
        } else {
            Ok(())
        }
    }
}

/// A started wait observed its caller's cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stopped;

/// Native failure and cancellation remain separate until the async adapter.
pub(crate) type StopResult<T, S> = Result<std::result::Result<T, <S as Stop>::Stopped>>;

/// [`MAX_TIMEOUT`] in the SDK's milliseconds.
pub(crate) const MAX_MILLIS: u32 = u32::MAX - 1;

/// The SDK's millisecond count for a finite wait, rounded up, or `None` when
/// the wait exceeds [`MAX_TIMEOUT`].
pub(crate) fn sdk_millis(wait: Duration) -> Option<u32> {
    Timeout::checked(wait).map(Timeout::millis)
}

/// [`sdk_millis`], failing with [`Error::InvalidInput`] for a wait
/// that exceeds [`MAX_TIMEOUT`].
pub(crate) fn to_ms_checked(wait: Duration) -> Result<u32> {
    Timeout::new(wait).map(Timeout::millis)
}

/// A finite SDK wait checked before the clock that will spend it starts.
/// Retaining the duration preserves sub-millisecond precision for deadlines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timeout(Duration);

impl Timeout {
    pub(crate) fn new(wait: Duration) -> Result<Self> {
        Self::checked(wait).ok_or(Error::InvalidInput(crate::InputDefect::TimeoutTooLong {
            requested: wait.into(),
        }))
    }

    fn checked(wait: Duration) -> Option<Self> {
        (wait <= MAX_TIMEOUT).then_some(Self(wait))
    }

    /// The original precision, for Rust waits that do not take SDK milliseconds.
    pub(crate) fn duration(self) -> Duration {
        self.0
    }

    pub(crate) fn is_zero(self) -> bool {
        self.0.is_zero()
    }

    /// Restrict an already checked wait without validating it again.
    pub(crate) fn min(self, step: Duration) -> Self {
        Self(self.0.min(step))
    }

    pub(crate) fn millis(self) -> u32 {
        // The checked constructor and narrowing operations bound this rounded
        // value by MAX_MILLIS, as the MAX_TIMEOUT assertion above establishes.
        self.0.as_nanos().div_ceil(1_000_000) as u32
    }

    /// Spend a checked wait without needing to represent its ending instant.
    #[cfg(any(feature = "file-io", test))]
    pub(crate) fn remaining_at(self, start: Instant, now: Instant) -> Self {
        Self(self.0.saturating_sub(now.saturating_duration_since(start)))
    }
}

/// One call's wait budget: when it ends.
///
/// It is built once from the caller's timeout, so that waiting for a lock,
/// pausing between retries and every SDK call all spend the same budget.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deadline {
    end: Instant,
}

impl Deadline {
    /// A budget of `timeout` that starts now.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] when `timeout` exceeds [`MAX_TIMEOUT`],
    /// or when the instant it ends at cannot be represented.
    pub(crate) fn after(timeout: Duration) -> Result<Self> {
        Self::starting(Instant::now(), Timeout::new(timeout)?)
    }

    /// A budget of `timeout` that starts at `start`: [`Self::after`], for a
    /// clock other than [`Instant::now`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] if the ending instant cannot be represented.
    /// The timeout's SDK range has already been checked.
    pub(crate) fn starting(start: Instant, timeout: Timeout) -> Result<Self> {
        let end = start.checked_add(timeout.0).ok_or({
            Error::InvalidInput(crate::InputDefect::TimeoutInstantOverflow {
                requested: timeout.0.into(),
            })
        })?;
        Ok(Self { end })
    }

    /// The same budget, ending `wait` after `now` if that comes first.
    pub(crate) fn within_at(mut self, now: Instant, wait: Duration) -> Self {
        self.end = now
            .checked_add(wait)
            .map_or(self.end, |end| end.min(self.end));
        self
    }

    /// The instant the budget ends.
    pub(crate) fn end(self) -> Instant {
        self.end
    }

    /// The time left, zero once the budget is spent.
    pub(crate) fn remaining(self) -> Duration {
        self.remaining_at(Instant::now()).duration()
    }

    /// The time left at `now`, zero once the budget is spent.
    pub(crate) fn remaining_at(self, now: Instant) -> Timeout {
        // Normal observations follow the budget's start. Also keep an injected
        // earlier clock bounded by the checked SDK range.
        Timeout(self.end.saturating_duration_since(now).min(MAX_TIMEOUT))
    }

    /// The time left as the SDK's millisecond timeout.
    ///
    /// It is rounded up like every other wait, so the last SDK call of a
    /// budget blocks until the budget ends instead of returning at once, and
    /// it is 0 only once the budget is spent. What is left of a budget never
    /// exceeds [`MAX_TIMEOUT`].
    pub(crate) fn remaining_ms(self) -> u32 {
        self.step_ms_at(Instant::now(), MAX_TIMEOUT)
    }

    /// One bounded step of the budget, rounded up in SDK milliseconds.
    pub(crate) fn step_ms_at(self, now: Instant, step: Duration) -> u32 {
        self.remaining_at(now).min(step).millis()
    }

    /// Whether the budget is spent.
    pub(crate) fn is_expired(self) -> bool {
        Instant::now() >= self.end
    }
}

/// The pause after an attempt that returned before its own end without a
/// value: the SDK's early return, which would otherwise busy-wait.
pub(crate) const EARLY_RETURN_PAUSE: Duration = Duration::from_millis(10);

/// Maximum consecutive notifications retried without yielding. An idle
/// response always backs off; an endless notification stream must do so too.
pub(crate) const IMMEDIATE_NOTIFICATION_RETRIES: usize = 8;

pub(crate) enum Retry<T> {
    Item(T),
    Progress,
    Idle,
}

impl<T> From<Option<T>> for Retry<T> {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Idle, Self::Item)
    }
}

/// Share one deadline across receiver captures and interruptible sender
/// connection queries. A zero budget still admits the first attempt. Native
/// errors and delivered items end the wait before any checkpoint can run.
pub(crate) fn wait_within<T, R: Into<Retry<T>>>(
    deadline: Deadline,
    stop: impl Stop,
    attempt: impl FnMut(Attempt) -> Result<R>,
) -> Result<Option<T>> {
    wait_within_clock_with_stop(deadline, stop, attempt, Instant::now, std::thread::sleep)
}

/// [`wait_within`] with `now` reading the clock and `sleep` pausing, so
/// that a test can drive the loop with a clock of its own.
///
/// The first attempt is made even when nothing is left of `deadline`, so a
/// spent or zero budget makes exactly one attempt, with a zero timeout.
///
/// Idle early returns and exhausted notification bursts are followed by
/// [`EARLY_RETURN_PAUSE`], never past the end of `deadline`. Notifications
/// otherwise retry immediately. An attempt that waited
/// until its end is followed at once by the next, so that a frame arriving in
/// between is not delayed by a pause.
#[cfg(test)]
pub(crate) fn wait_within_clock<T, R: Into<Retry<T>>>(
    deadline: Deadline,
    attempt: impl FnMut(Attempt) -> Result<R>,
    now: impl FnMut() -> Instant,
    sleep: impl FnMut(Duration),
) -> Result<Option<T>> {
    wait_within_clock_with_stop(deadline, NeverStop, attempt, now, sleep)
}

pub(crate) fn wait_within_clock_with_stop<T, R: Into<Retry<T>>, S: Stop>(
    deadline: Deadline,
    stop: S,
    mut attempt: impl FnMut(Attempt) -> Result<R>,
    mut now: impl FnMut() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> Result<Option<T>> {
    let mut notifications = 0;
    loop {
        let this = Attempt(deadline.within_at(now(), POLL_INTERVAL));
        let progress = match attempt(this)?.into() {
            Retry::Item(value) => return Ok(Some(value)),
            Retry::Progress => true,
            Retry::Idle => false,
        };
        let mut returned = now();
        if deadline.remaining_at(returned).is_zero() {
            return Ok(None);
        }
        if returned < this.0.end() && (!progress || notifications >= IMMEDIATE_NOTIFICATION_RETRIES)
        {
            // Before the attempt's end, and so before the deadline's.
            sleep(EARLY_RETURN_PAUSE.min(deadline.remaining_at(returned).duration()));
            returned = now();
            notifications = 0;
        } else if progress && returned < this.0.end() {
            notifications += 1;
        } else {
            notifications = 0;
        }
        // The attempt has returned without an item. All native guards are
        // gone. Time spent servicing the checkpoint counts against this wait.
        if deadline.remaining_at(returned).is_zero()
            || stop.checkpoint().is_err()
            || (S::HAS_CALLBACK && deadline.remaining_at(now()).is_zero())
        {
            return Ok(None);
        }
    }
}

/// A single attempt, bounded by both the caller's deadline and the poll interval.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attempt(pub(crate) Deadline);

/// Each wait and the SDK timeout it becomes, `None` where it is refused.
#[cfg(test)]
pub(crate) fn rounding_table() -> [(Duration, Option<u32>); 9] {
    const MS: Duration = Duration::from_millis(1);
    const NS: Duration = Duration::from_nanos(1);
    [
        (Duration::ZERO, Some(0)),
        (NS, Some(1)),
        (Duration::from_nanos(999_999), Some(1)),
        (MS, Some(1)),
        (MS + NS, Some(2)),
        (MAX_TIMEOUT - NS, Some(u32::MAX - 1)),
        (MAX_TIMEOUT, Some(u32::MAX - 1)),
        (MAX_TIMEOUT + NS, None),
        (Duration::MAX, None),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interruptible_wait_honors_the_first_poll_and_original_deadline() {
        for (budget, stop, polls, expected) in [
            (0, true, &[0][..], ControlFlow::Continue(None)),
            (250, true, &[100], ControlFlow::Break("cancel")),
            (115, false, &[100], ControlFlow::Continue(None)),
            (250, false, &[100, 100, 10], ControlFlow::Continue(None)),
        ] {
            let now = Cell::new(Instant::now());
            let mut attempts = Vec::new();
            let check = || {
                now.set(now.get() + Duration::from_millis(20));
                if stop {
                    ControlFlow::Break("cancel")
                } else {
                    ControlFlow::Continue(())
                }
            };
            let wait = Interruptible::new(&(), &check);
            let result = wait.wait(Duration::from_millis(budget), |(), deadline, checkpoint| {
                now.set(deadline.end() - Duration::from_millis(budget));
                wait_within_clock_with_stop(
                    deadline,
                    checkpoint,
                    |attempt| {
                        attempts.push(attempt.0.remaining_at(now.get()).millis());
                        now.set(attempt.0.end());
                        Ok(None::<()>)
                    },
                    || now.get(),
                    |_| panic!("a full wait cannot need backoff"),
                )
            });
            assert_eq!(result.unwrap(), expected);
            assert_eq!(attempts, polls);
        }
    }

    #[test]
    fn interruptible_wait_does_not_check_over_a_delivered_item() {
        let never = || -> ControlFlow<()> { panic!("item already delivered") };
        let result = Interruptible::new(&(), &never)
            .wait(Duration::from_secs(1), |(), deadline, stop| {
                wait_within(deadline, stop, |_| Ok(Some(42)))
            });
        assert_eq!(result.unwrap(), ControlFlow::Continue(Some(42)));
    }

    #[test]
    fn synchronous_stops_are_uninhabited_and_cancellable_stops_are_values() {
        fn _never(s: <NeverStop as Stop>::Stopped) -> ! {
            match s {}
        }
        let Ok(()) = NeverStop.check();
        let cancelled = AtomicBool::new(false);
        assert_eq!((&cancelled).check(), Ok(()));
        cancelled.store(true, Ordering::Release);
        assert_eq!((&cancelled).check(), Err(Stopped));
    }

    #[test]
    fn checked_waits_keep_sub_millisecond_precision_and_the_sdk_bound() {
        for (wait, millis) in rounding_table() {
            match (Timeout::new(wait), millis) {
                (Ok(timeout), Some(millis)) => {
                    assert_eq!(timeout.millis(), millis);
                    let start = Instant::now();
                    assert_eq!(timeout.remaining_at(start, start).duration(), wait);
                    assert_eq!(
                        timeout.remaining_at(start, start + wait).duration(),
                        Duration::ZERO
                    );
                }
                (
                    Err(Error::InvalidInput(crate::InputDefect::TimeoutTooLong { requested })),
                    None,
                ) => {
                    assert_eq!(requested, wait);
                }
                (other, _) => panic!("{wait:?} checked as {other:?}"),
            }
        }
    }

    #[test]
    fn checked_remainders_keep_their_bound_when_narrowed() {
        assert!(Timeout::checked(MAX_TIMEOUT).is_some());
        assert!(Timeout::checked(MAX_TIMEOUT + Duration::from_nanos(1)).is_none());
        let start = Instant::now();
        for wait in [Duration::ZERO, Duration::from_nanos(1), MAX_TIMEOUT] {
            let timeout = Timeout::checked(wait).unwrap();
            for elapsed in [Duration::ZERO, Duration::from_nanos(1), MAX_TIMEOUT] {
                let remaining = timeout.remaining_at(start, start + elapsed);
                for step in [Duration::ZERO, Duration::from_nanos(1), Duration::MAX] {
                    let bounded = remaining.min(step);
                    assert!(bounded.duration() <= remaining.duration());
                    assert!(bounded.duration() <= step);
                    assert!(bounded.millis() <= MAX_MILLIS);
                }
            }
        }
        let deadline = Deadline::starting(start, Timeout::checked(MAX_TIMEOUT).unwrap()).unwrap();
        // A synthetic observation before the start also preserves the SDK bound.
        assert_eq!(
            deadline
                .remaining_at(start - Duration::from_secs(1))
                .millis(),
            MAX_MILLIS
        );
    }

    #[test]
    fn deadline_steps_round_up_without_extending_the_remaining_budget() {
        let start = Instant::now();
        let deadline =
            Deadline::starting(start, Timeout::new(Duration::from_millis(2)).unwrap()).unwrap();
        assert_eq!(deadline.step_ms_at(start, Duration::ZERO), 0);
        assert_eq!(deadline.step_ms_at(start, Duration::from_nanos(1)), 1);
        assert_eq!(deadline.step_ms_at(start, Duration::MAX), 2);
        assert_eq!(
            deadline.step_ms_at(start + Duration::from_micros(1_999), Duration::MAX),
            1
        );
        assert_eq!(deadline.step_ms_at(deadline.end(), Duration::MAX), 0);
    }

    #[test]
    fn finite_waits_round_up_and_never_reach_the_indefinite_value() {
        assert_eq!(MAX_TIMEOUT, Duration::from_millis(u64::from(u32::MAX) - 1));
        for (wait, millis) in rounding_table() {
            assert_eq!(sdk_millis(wait), millis, "{wait:?}");
            match (to_ms_checked(wait), millis) {
                (Ok(value), Some(millis)) => assert_eq!(value, millis, "{wait:?}"),
                (Err(Error::InvalidInput(reason)), None) => {
                    assert!(
                        matches!(reason, crate::InputDefect::TimeoutTooLong { .. }),
                        "{reason}"
                    );
                }
                (other, _) => panic!("{wait:?} converted to {other:?}"),
            }
        }
    }

    #[test]
    fn a_deadline_is_validated_once_and_its_remainder_is_rounded_up() {
        for (wait, millis) in rounding_table() {
            assert_eq!(Deadline::after(wait).is_ok(), millis.is_some(), "{wait:?}");
        }

        let zero = Deadline::after(Duration::ZERO).unwrap();
        assert!(zero.is_expired());
        assert_eq!(zero.remaining(), Duration::ZERO);
        assert_eq!(zero.remaining_ms(), 0);

        let start = Instant::now();
        let longest = Deadline::starting(start, Timeout::new(MAX_TIMEOUT).unwrap()).unwrap();
        assert!(!longest.is_expired());
        assert_eq!(longest.end(), start + MAX_TIMEOUT);
        // Rounded up, the time left is still the full budget, never u32::MAX.
        assert_eq!(longest.remaining_at(start).millis(), u32::MAX - 1);

        // A sub-millisecond remainder waits a whole millisecond.
        let short = Deadline::after(Duration::from_nanos(1)).unwrap();
        assert!(short.remaining_ms() <= 1);
        let short = Deadline::after(Duration::from_millis(500)).unwrap();
        assert!((1..=500).contains(&short.remaining_ms()));
    }

    #[test]
    fn a_narrowed_deadline_never_extends_the_budget() {
        let deadline = Deadline::after(Duration::from_secs(60)).unwrap();
        let now = Instant::now();
        let attempt = deadline.within_at(now, Duration::from_millis(100));
        assert_eq!(attempt.end(), now + Duration::from_millis(100));
        assert!(attempt.end() <= deadline.end());
        assert!(attempt.remaining() <= Duration::from_millis(100));

        let short = Deadline::after(Duration::from_millis(5)).unwrap();
        let now = Instant::now();
        assert_eq!(
            short.within_at(now, Duration::from_secs(60)).end(),
            short.end()
        );
        assert_eq!(short.within_at(now, Duration::MAX).end(), short.end());
        // A budget spent before `now` stays spent.
        let later = short.end() + Duration::from_secs(1);
        assert_eq!(
            short.within_at(later, Duration::from_millis(100)).end(),
            short.end()
        );
        assert_eq!(short.remaining_at(later).duration(), Duration::ZERO);
    }

    #[test]
    fn a_deadline_can_start_at_an_instant_of_another_clock() {
        let start = Instant::now() + Duration::from_secs(3600);
        let deadline =
            Deadline::starting(start, Timeout::new(Duration::from_millis(50)).unwrap()).unwrap();
        assert_eq!(deadline.end(), start + Duration::from_millis(50));
        assert_eq!(
            deadline.remaining_at(start).duration(),
            Duration::from_millis(50)
        );
        assert_eq!(
            deadline
                .remaining_at(start + Duration::from_millis(30))
                .duration(),
            Duration::from_millis(20)
        );
        for (wait, millis) in rounding_table() {
            assert_eq!(
                Timeout::new(wait)
                    .and_then(|wait| Deadline::starting(start, wait))
                    .is_ok(),
                millis.is_some(),
                "{wait:?}"
            );
        }
    }
}
