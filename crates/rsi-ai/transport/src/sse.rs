use crate::{
    ByteStream, MAX_HTTP_RESPONSE_ITEM_BYTES, MAX_PROVIDER_SSE_FRAME_BYTES, SseTermination,
    TransportError,
};
use async_stream::try_stream;
use futures_util::{Stream, StreamExt as _};
use memchr::{memchr, memchr2};
use std::{
    collections::BTreeMap,
    fmt,
    pin::Pin,
    sync::{Arc, LazyLock, Mutex},
};
use tokio::sync::Notify;

const ADMISSION_UNIT_BYTES: usize = 256 * 1024;
const MAXIMUM_ADMISSION_UNITS: usize = MAX_PROVIDER_SSE_FRAME_BYTES / ADMISSION_UNIT_BYTES;
const MAXIMUM_ADMISSION_CLAIMS: usize = 1_024;
const _: () = assert!(MAX_PROVIDER_SSE_FRAME_BYTES.is_multiple_of(ADMISSION_UNIT_BYTES));

static FRAME_ADMISSION: LazyLock<Arc<AdmissionPool>> = LazyLock::new(|| {
    Arc::new(AdmissionPool::new(
        ADMISSION_UNIT_BYTES,
        MAXIMUM_ADMISSION_UNITS,
    ))
});

/// Pull-based decoded SSE `data` fields.
pub type SseStream = Pin<Box<dyn Stream<Item = Result<SseData, TransportError>> + Send + 'static>>;

/// One decoded SSE `data` value that retains its actual byte admission.
pub struct SseData {
    data: String,
    _admission: FrameLease,
}

impl SseData {
    /// Returns the decoded `data` field without transferring its admission.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.data
    }
}

impl fmt::Debug for SseData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SseData")
            .field("bytes", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// Decodes SSE framing incrementally under one provider-selected finite frame bound.
pub fn decode_sse(
    body: ByteStream,
    termination: SseTermination,
    maximum_frame_bytes: usize,
) -> SseStream {
    decode_sse_with_idle(body, termination, maximum_frame_bytes, None)
}

/// Decodes frames with an optional network-read idle allowance. Local admission
/// and downstream consumer waits never charge this allowance.
pub fn decode_sse_with_idle(
    mut body: ByteStream,
    termination: SseTermination,
    maximum_frame_bytes: usize,
    idle_timeout: Option<std::time::Duration>,
) -> SseStream {
    Box::pin(try_stream! {
        validate_frame_limit(maximum_frame_bytes)?;
        let begin = || FrameAdmission::begin(Arc::clone(&FRAME_ADMISSION), maximum_frame_bytes);
        let mut admission = begin().await?;
        let mut frame = Vec::new();
        let mut line_start = 0;
        let mut previous_was_cr = false;
        let mut remaining = idle_timeout;
        loop {
            tokio::task::consume_budget().await;
            let next = if let Some(time) = &mut remaining {
                if time.is_zero() {
                    Err(idle_error())?;
                }
                let started = tokio::time::Instant::now();
                let next = tokio::time::timeout(*time, body.next()).await.map_err(|_| idle_error())?;
                *time = time.saturating_sub(started.elapsed());
                next
            } else {
                body.next().await
            };
            let Some(chunk) = next else { break; };
            let chunk = chunk?;
            if chunk.len() > MAX_HTTP_RESPONSE_ITEM_BYTES {
                Err(TransportError::new(
                    "sse.transport_item_too_large",
                    format!("SSE transport item exceeds {MAX_HTTP_RESPONSE_ITEM_BYTES} bytes"),
                ))?;
            }
            if chunk.is_empty() {
                continue;
            }
            let mut offset = usize::from(previous_was_cr && chunk[0] == b'\n');
            previous_was_cr = false;
            while offset < chunk.len() {
                let end = memchr2(b'\r', b'\n', &chunk[offset..])
                    .map_or(chunk.len(), |length| offset + length);
                let terminated = end < chunk.len();
                if end == offset && frame.len() == line_start {
                    let decoded = decode_sse_frame(std::mem::take(&mut frame))?;
                    line_start = 0;
                    remaining = idle_timeout;
                    if let Some(mut data) = decoded {
                        if termination == SseTermination::DoneSentinel && data == "[DONE]" {
                            return;
                        }
                        if admission.allocated_units > 1
                            && admission.pool.units_for_bytes(data.len().max(1)) < admission.allocated_units
                        {
                            data.shrink_to_fit();
                        }
                        let lease = admission.seal(data.capacity());
                        yield SseData { data, _admission: lease };
                    } else {
                        drop(admission);
                    }
                    admission = begin().await?;
                } else {
                    let projected = frame.len() + (end - offset) + usize::from(terminated);
                    if projected > maximum_frame_bytes {
                        Err(frame_too_large(maximum_frame_bytes))?;
                    }
                    if projected > frame.capacity() {
                        let capacity = if terminated && frame.is_empty() {
                            projected
                        } else {
                            next_frame_capacity(frame.capacity(), projected, maximum_frame_bytes)
                        };
                        prepare_frame_capacity(&mut frame, &mut admission, capacity).await;
                    }
                    frame.extend_from_slice(&chunk[offset..end]);
                    if !terminated {
                        break;
                    }
                    frame.push(b'\n');
                    line_start = frame.len();
                }
                offset = end + 1;
                if chunk[end] == b'\r' {
                    previous_was_cr = offset == chunk.len();
                    if chunk.get(offset) == Some(&b'\n') {
                        offset += 1;
                    }
                }
            }
        }
        if !frame.is_empty() {
            Err(TransportError::new("sse.incomplete_frame", "SSE stream ended inside a frame"))?;
        }
        if termination == SseTermination::DoneSentinel {
            Err(TransportError::new("sse.missing_done", "SSE stream ended without [DONE]"))?;
        }
    })
}

fn idle_error() -> TransportError {
    TransportError::new("http.timeout", "SSE stream idle timeout")
}

async fn prepare_frame_capacity(
    frame: &mut Vec<u8>,
    admission: &mut FrameAdmission,
    capacity: usize,
) {
    admission.ensure_bytes(capacity).await;
    frame.reserve_exact(capacity - frame.len());
}

fn next_frame_capacity(
    current_capacity: usize,
    projected_len: usize,
    maximum_frame_bytes: usize,
) -> usize {
    (current_capacity * 2)
        .max(1_024)
        .max(projected_len.next_power_of_two())
        .min(maximum_frame_bytes)
}

fn validate_frame_limit(maximum_frame_bytes: usize) -> Result<(), TransportError> {
    if maximum_frame_bytes == 0 || maximum_frame_bytes > MAX_PROVIDER_SSE_FRAME_BYTES {
        return Err(TransportError::new(
            "sse.invalid_frame_limit",
            format!("SSE frame limit must be between 1 and {MAX_PROVIDER_SSE_FRAME_BYTES} bytes"),
        ));
    }
    Ok(())
}

fn frame_too_large(maximum_frame_bytes: usize) -> TransportError {
    TransportError::new(
        "sse.frame_too_large",
        format!("SSE frame exceeds {maximum_frame_bytes} bytes"),
    )
}

fn decode_sse_frame(mut frame: Vec<u8>) -> Result<Option<String>, TransportError> {
    let invalid_utf8 = || TransportError::new("sse.invalid_utf8", "SSE frame is not valid UTF-8");
    let mut read = 0;
    let mut write = 0;
    let mut found = false;
    while read < frame.len() {
        let line_end =
            memchr(b'\n', &frame[read..]).map_or(frame.len(), |relative| read + relative);
        let line = &frame[read..line_end];
        if line.starts_with(b"data:") {
            let mut value_start = read + b"data:".len();
            if frame.get(value_start) == Some(&b' ') {
                value_start += 1;
            }
            if found {
                frame[write] = b'\n';
                write += 1;
            }
            frame.copy_within(value_start..line_end, write);
            write += line_end - value_start;
            found = true;
        } else {
            std::str::from_utf8(line).map_err(|_| invalid_utf8())?;
        }
        read = line_end + 1;
    }
    if !found {
        return Ok(None);
    }
    frame.truncate(write);
    String::from_utf8(frame)
        .map(Some)
        .map_err(|_| invalid_utf8())
}

#[derive(Debug)]
struct AdmissionPool {
    unit_bytes: usize,
    total_units: usize,
    state: Mutex<AdmissionState>,
}

#[derive(Debug, Default)]
struct AdmissionState {
    next_claim: u64,
    next_ticket: u64,
    fixed_units: usize,
    declared_maximum_units: usize,
    claims: BTreeMap<u64, Claim>,
    waiters: BTreeMap<u64, Waiter>,
}

#[derive(Clone, Copy, Debug)]
struct Claim {
    maximum_units: usize,
    allocated_units: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WaitKind {
    Growth,
    Begin,
}

#[derive(Clone, Debug)]
struct Waiter {
    claim: u64,
    target_units: usize,
    kind: WaitKind,
    changed: Arc<Notify>,
}

impl AdmissionPool {
    fn new(unit_bytes: usize, total_units: usize) -> Self {
        assert!(unit_bytes > 0);
        assert!(total_units > 0);
        Self {
            unit_bytes,
            total_units,
            state: Mutex::new(AdmissionState::default()),
        }
    }

    fn units_for_bytes(&self, bytes: usize) -> usize {
        bytes.div_ceil(self.unit_bytes)
    }

    fn register_claim(&self, maximum_units: usize) -> Result<(u64, usize), TransportError> {
        debug_assert!((1..=self.total_units).contains(&maximum_units));
        let mut state = self.lock();
        if state.claims.len() >= MAXIMUM_ADMISSION_CLAIMS {
            return Err(TransportError::new(
                "sse.admission_capacity",
                "SSE unfinished-frame admission capacity is exhausted",
            ));
        }
        state.next_claim += 1;
        let claim = state.next_claim;
        state.declared_maximum_units += maximum_units;
        // Most streams can all grow to their ceilings. Never bypass an older waiter.
        let allocated_units = usize::from(
            state.waiters.is_empty()
                && state.fixed_units + state.declared_maximum_units <= self.total_units,
        );
        state.claims.insert(
            claim,
            Claim {
                maximum_units,
                allocated_units,
            },
        );
        Ok((claim, allocated_units))
    }

    async fn wait_for(&self, claim: u64, target_units: usize) {
        let (ticket, changed) = {
            let mut state = self.lock();
            let current = state.claims[&claim];
            debug_assert!(
                target_units > current.allocated_units && target_units <= current.maximum_units
            );
            if state.waiters.is_empty()
                && state.fixed_units + state.declared_maximum_units <= self.total_units
            {
                state.claims.get_mut(&claim).unwrap().allocated_units = target_units;
                return;
            }
            state.next_ticket += 1;
            let ticket = state.next_ticket;
            let changed = Arc::new(Notify::new());
            state.waiters.insert(
                ticket,
                Waiter {
                    claim,
                    target_units,
                    kind: if current.allocated_units == 0 {
                        WaitKind::Begin
                    } else {
                        WaitKind::Growth
                    },
                    changed: Arc::clone(&changed),
                },
            );
            self.schedule_waiters(state);
            (ticket, changed)
        };
        let mut registration = WaitRegistration {
            pool: self,
            ticket,
            active: true,
        };
        // There is exactly one waiter for this notification. A grant before
        // the first poll leaves a permit for it.
        changed.notified().await;
        registration.active = false;
    }

    fn schedule_waiters<'a>(&'a self, mut state: std::sync::MutexGuard<'a, AdmissionState>) {
        while !state.waiters.is_empty() {
            let Some(ticket) = select_waiter(&state, self.total_units) else {
                return;
            };
            let waiter = state.waiters.remove(&ticket).expect("selected waiter");
            state
                .claims
                .get_mut(&waiter.claim)
                .expect("waiting claim")
                .allocated_units = waiter.target_units;
            let more = !state.waiters.is_empty();
            drop(state);
            waiter.changed.notify_one();
            if !more {
                return;
            }
            state = self.lock();
        }
    }

    fn finish_claim(&self, claim: u64, retained: usize) {
        let mut state = self.lock();
        let current = state.claims.remove(&claim).expect("unfinished frame");
        debug_assert!(retained <= current.allocated_units);
        state.declared_maximum_units -= current.maximum_units;
        state.fixed_units += retained;
        self.schedule_waiters(state);
    }

    fn release_fixed(&self, units: usize) {
        let mut state = self.lock();
        state.fixed_units -= units;
        self.schedule_waiters(state);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AdmissionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
thread_local! { static ADMISSION_WORK: std::cell::Cell<[u64; 4]> = const { std::cell::Cell::new([0; 4]) }; }
#[cfg(test)]
fn count_admission_work(index: usize, amount: usize) {
    ADMISSION_WORK.with(|work| {
        let mut counts = work.get();
        counts[index] += amount as u64;
        work.set(counts);
    });
}

fn select_waiter(state: &AdmissionState, total_units: usize) -> Option<u64> {
    let simulation = std::cell::OnceCell::new();
    let mut rejected = std::collections::BTreeSet::new();
    for kind in [WaitKind::Growth, WaitKind::Begin] {
        for (ticket, waiter) in &state.waiters {
            #[cfg(test)]
            count_admission_work(0, 1);
            if waiter.kind != kind {
                continue;
            }
            let Some(claim) = state.claims.get(&waiter.claim) else {
                continue;
            };
            let shape = (
                claim.maximum_units,
                claim.allocated_units,
                waiter.target_units,
            );
            if rejected.contains(&shape) {
                continue;
            }
            if safe_with_simulation(state, waiter, total_units, &simulation) {
                return Some(*ticket);
            }
            rejected.insert(shape);
        }
    }
    None
}

struct SafetySimulation {
    used: usize,
    // Sorted by remaining demand; identities only remove the replaced claim.
    claims: Vec<(usize, usize, u64)>,
}
impl SafetySimulation {
    fn capture(state: &AdmissionState) -> Option<Self> {
        let mut used = state.fixed_units;
        let mut claims = Vec::with_capacity(state.claims.len());
        for (id, claim) in &state.claims {
            #[cfg(test)]
            count_admission_work(2, 1);
            if claim.allocated_units > claim.maximum_units {
                return None;
            }
            used = used.checked_add(claim.allocated_units)?;
            if claim.allocated_units != 0 {
                claims.push((
                    claim.maximum_units - claim.allocated_units,
                    claim.allocated_units,
                    *id,
                ));
            }
        }
        #[cfg(test)]
        count_admission_work(3, claims.len());
        claims.sort_unstable();
        Some(Self { used, claims })
    }
    fn permits(&self, waiter: &Waiter, current: &Claim, total_units: usize) -> bool {
        let Some(mut work) = self
            .used
            .checked_add(waiter.target_units - current.allocated_units)
            .and_then(|used| total_units.checked_sub(used))
        else {
            return false;
        };
        let remaining = current.maximum_units - waiter.target_units;
        let mut existing = self
            .claims
            .iter()
            .filter(|(_, _, id)| *id != waiter.claim)
            .peekable();
        let mut inserted = false;
        loop {
            let (remaining, allocated) =
                if !inserted && existing.peek().is_none_or(|claim| remaining <= claim.0) {
                    inserted = true;
                    (remaining, waiter.target_units)
                } else if let Some(&(remaining, allocated, _)) = existing.next() {
                    (remaining, allocated)
                } else {
                    return true;
                };
            #[cfg(test)]
            count_admission_work(2, 1);
            if remaining > work {
                return false;
            }
            work = work.checked_add(allocated).expect("bounded SSE simulation");
        }
    }
}

fn safe_with_simulation(
    state: &AdmissionState,
    waiter: &Waiter,
    total_units: usize,
    simulation: &std::cell::OnceCell<Option<SafetySimulation>>,
) -> bool {
    #[cfg(test)]
    count_admission_work(1, 1);
    let Some(current) = state.claims.get(&waiter.claim) else {
        return false;
    };
    if waiter.target_units <= current.allocated_units || waiter.target_units > current.maximum_units
    {
        return false;
    }
    if state
        .fixed_units
        .checked_add(state.declared_maximum_units)
        .is_some_and(|declared| declared <= total_units)
    {
        return true;
    }
    simulation
        .get_or_init(|| SafetySimulation::capture(state))
        .as_ref()
        .is_some_and(|simulation| simulation.permits(waiter, current, total_units))
}
#[cfg(test)]
fn safe_after_grant(state: &AdmissionState, waiter: &Waiter, total_units: usize) -> bool {
    safe_with_simulation(state, waiter, total_units, &std::cell::OnceCell::new())
}

#[cfg(test)]
fn slow_safe_after_grant(state: &AdmissionState, waiter: &Waiter, total_units: usize) -> bool {
    #[cfg(test)]
    count_admission_work(1, 1);
    let Some(current) = state.claims.get(&waiter.claim) else {
        return false;
    };
    if waiter.target_units <= current.allocated_units || waiter.target_units > current.maximum_units
    {
        return false;
    }
    if state
        .fixed_units
        .checked_add(state.declared_maximum_units)
        .is_some_and(|declared| declared <= total_units)
    {
        return true;
    }
    let mut used = state.fixed_units;
    let mut unfinished = Vec::with_capacity(state.claims.len());
    for (id, claim) in &state.claims {
        #[cfg(test)]
        count_admission_work(2, 1);
        let allocated = if *id == waiter.claim {
            waiter.target_units
        } else {
            claim.allocated_units
        };
        if allocated > claim.maximum_units {
            return false;
        }
        if allocated == 0 {
            continue;
        }
        let Some(next_used) = used.checked_add(allocated) else {
            return false;
        };
        used = next_used;
        unfinished.push((allocated, claim.maximum_units - allocated));
    }
    let Some(mut work) = total_units.checked_sub(used) else {
        return false;
    };
    #[cfg(test)]
    count_admission_work(3, unfinished.len());
    unfinished.sort_unstable_by_key(|(_, remaining)| *remaining);
    for (allocated, remaining) in unfinished {
        if remaining > work {
            return false;
        }
        work = work
            .checked_add(allocated)
            .expect("bounded SSE admission simulation cannot overflow");
    }
    true
}

struct WaitRegistration<'a> {
    pool: &'a AdmissionPool,
    ticket: u64,
    active: bool,
}

impl Drop for WaitRegistration<'_> {
    fn drop(&mut self) {
        if self.active {
            self.pool.lock().waiters.remove(&self.ticket);
        }
    }
}

struct FrameAdmission {
    pool: Arc<AdmissionPool>,
    claim: Option<u64>,
    allocated_units: usize,
}

impl FrameAdmission {
    async fn begin(
        pool: Arc<AdmissionPool>,
        maximum_frame_bytes: usize,
    ) -> Result<Self, TransportError> {
        let maximum_units = pool.units_for_bytes(maximum_frame_bytes);
        let (claim, allocated_units) = pool.register_claim(maximum_units)?;
        let mut admission = Self {
            pool,
            claim: Some(claim),
            allocated_units,
        };
        if allocated_units == 0 {
            admission.pool.wait_for(claim, 1).await;
            admission.allocated_units = 1;
        }
        Ok(admission)
    }

    async fn ensure_bytes(&mut self, bytes: usize) {
        let target_units = self.pool.units_for_bytes(bytes);
        if target_units > self.allocated_units {
            self.pool
                .wait_for(self.claim.expect("unfinished frame"), target_units)
                .await;
            self.allocated_units = target_units;
        }
    }

    fn seal(mut self, actual_bytes: usize) -> FrameLease {
        let units = self.pool.units_for_bytes(actual_bytes.max(1));
        let claim = self.claim.take().expect("unfinished SSE admission exists");
        self.pool.finish_claim(claim, units);
        FrameLease {
            pool: Arc::clone(&self.pool),
            units,
        }
    }
}

impl Drop for FrameAdmission {
    fn drop(&mut self) {
        if let Some(claim) = self.claim.take() {
            self.pool.finish_claim(claim, 0);
        }
    }
}

struct FrameLease {
    pool: Arc<AdmissionPool>,
    units: usize,
}

impl Drop for FrameLease {
    fn drop(&mut self) {
        self.pool.release_fixed(self.units);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optimized_selection_matches_completion_safety_oracle() {
        let shapes: Vec<_> = (1..=4)
            .flat_map(|maximum| (0..=maximum).map(move |allocated| (maximum, allocated)))
            .collect();
        for count in 0..=3 {
            for code in 0..shapes.len().pow(count) {
                let mut code = code;
                let mut state = AdmissionState::default();
                for id in 0..u64::from(count) {
                    let (maximum_units, allocated_units) = shapes[code % shapes.len()];
                    code /= shapes.len();
                    state.declared_maximum_units += maximum_units;
                    state.claims.insert(
                        id,
                        Claim {
                            maximum_units,
                            allocated_units,
                        },
                    );
                    for target_units in 1..=maximum_units + 1 {
                        state.waiters.insert(
                            state.waiters.len() as u64,
                            Waiter {
                                claim: id,
                                target_units,
                                kind: if allocated_units == 0 {
                                    WaitKind::Begin
                                } else {
                                    WaitKind::Growth
                                },
                                changed: Arc::new(Notify::new()),
                            },
                        );
                    }
                }
                for total in 1..=4 {
                    for fixed in 0..=total {
                        state.fixed_units = fixed;
                        for waiter in state.waiters.values() {
                            assert_eq!(
                                safe_after_grant(&state, waiter, total),
                                slow_safe_after_grant(&state, waiter, total),
                                "state={state:?} waiter={waiter:?} total={total}"
                            );
                        }
                        let expected =
                            [WaitKind::Growth, WaitKind::Begin]
                                .into_iter()
                                .find_map(|kind| {
                                    state.waiters.iter().find_map(|(ticket, waiter)| {
                                        (waiter.kind == kind
                                            && slow_safe_after_grant(&state, waiter, total))
                                        .then_some(*ticket)
                                    })
                                });
                        assert_eq!(
                            select_waiter(&state, total),
                            expected,
                            "state={state:?} total={total}"
                        );
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn contended_admission_cost() {
        use futures_util::FutureExt as _;
        for count in [32, 128, 256] {
            let pool = Arc::new(AdmissionPool::new(1, count + 1));
            let mut growing = FrameAdmission::begin(pool.clone(), count + 1)
                .await
                .unwrap();
            let mut residents = Vec::new();
            for _ in 1..count {
                residents.push(FrameAdmission::begin(pool.clone(), 2).await.unwrap());
            }
            ADMISSION_WORK.with(|work| work.set([0; 4]));
            let started = std::time::Instant::now();
            let mut growth = Box::pin(growing.ensure_bytes(2));
            assert!(growth.as_mut().now_or_never().is_none());
            eprintln!(
                "sse phase=growth claims={count} elapsed={:?} work={:?}",
                started.elapsed(),
                ADMISSION_WORK.with(std::cell::Cell::get)
            );
            ADMISSION_WORK.with(|work| work.set([0; 4]));
            let started = std::time::Instant::now();
            let mut begins = Vec::new();
            for _ in 0..count {
                let mut begin = Box::pin(FrameAdmission::begin(pool.clone(), count + 1));
                assert!(begin.as_mut().now_or_never().is_none());
                begins.push(begin);
            }
            eprintln!(
                "sse phase=begin retained={count} waiting={count} elapsed={:?} work={:?}",
                started.elapsed(),
                ADMISSION_WORK.with(std::cell::Cell::get)
            );
            let work = ADMISSION_WORK.with(std::cell::Cell::get);
            assert!(work[1] <= 2 * count as u64, "begin evaluations: {work:?}");
            assert!(
                work[2] <= 2 * (count * count) as u64,
                "begin claim visits: {work:?}"
            );
            ADMISSION_WORK.with(|work| work.set([0; 4]));
            let started = std::time::Instant::now();
            drop(begins);
            eprintln!(
                "sse phase=cancel waiting={count} elapsed={:?} work={:?}",
                started.elapsed(),
                ADMISSION_WORK.with(std::cell::Cell::get)
            );
            let work = ADMISSION_WORK.with(std::cell::Cell::get);
            assert!(work[1] <= 4 * count as u64, "cancel evaluations: {work:?}");
            assert!(
                work[2] <= 4 * (count * count) as u64,
                "cancel claim visits: {work:?}"
            );
            drop(growth);
            drop(growing);
            drop(residents);
            assert!(pool.lock().claims.is_empty());
            assert!(pool.lock().waiters.is_empty());
        }
    }

    #[test]
    fn safe_state_rejects_partial_allocation_deadlock() {
        let mut state = AdmissionState {
            fixed_units: 0,
            ..AdmissionState::default()
        };
        state.claims.insert(
            1,
            Claim {
                maximum_units: 2,
                allocated_units: 1,
            },
        );
        state.claims.insert(
            2,
            Claim {
                maximum_units: 2,
                allocated_units: 1,
            },
        );
        state.declared_maximum_units = 4;
        assert!(safe_after_grant(
            &state,
            &Waiter {
                claim: 1,
                target_units: 2,
                kind: WaitKind::Growth,
                changed: Arc::new(Notify::new()),
            },
            3,
        ));
        state.fixed_units = 1;
        assert!(!safe_after_grant(
            &state,
            &Waiter {
                claim: 1,
                target_units: 2,
                kind: WaitKind::Growth,
                changed: Arc::new(Notify::new()),
            },
            3,
        ));
    }

    #[test]
    fn unadmitted_large_claim_does_not_block_a_small_candidate() {
        let mut state = AdmissionState {
            fixed_units: 1,
            declared_maximum_units: 5,
            ..AdmissionState::default()
        };
        state.claims.insert(
            1,
            Claim {
                maximum_units: 3,
                allocated_units: 0,
            },
        );
        state.claims.insert(
            2,
            Claim {
                maximum_units: 2,
                allocated_units: 0,
            },
        );
        let waiter = |claim| Waiter {
            claim,
            target_units: 1,
            kind: WaitKind::Begin,
            changed: Arc::new(Notify::new()),
        };
        assert!(!safe_after_grant(&state, &waiter(1), 3));
        assert!(safe_after_grant(&state, &waiter(2), 3));
    }

    #[test]
    fn two_unit_pool_rejects_the_incremental_allocation_deadlock() {
        let mut state = AdmissionState::default();
        state.claims.insert(
            1,
            Claim {
                maximum_units: 2,
                allocated_units: 1,
            },
        );
        state.claims.insert(
            2,
            Claim {
                maximum_units: 2,
                allocated_units: 0,
            },
        );
        state.declared_maximum_units = 4;

        assert!(!safe_after_grant(
            &state,
            &Waiter {
                claim: 2,
                target_units: 1,
                kind: WaitKind::Begin,
                changed: Arc::new(Notify::new()),
            },
            2,
        ));
    }

    #[test]
    fn ungrantable_growth_does_not_block_a_safe_begin_waiter() {
        let mut state = AdmissionState::default();
        state.claims.insert(
            1,
            Claim {
                maximum_units: 1,
                allocated_units: 1,
            },
        );
        state.claims.insert(
            2,
            Claim {
                maximum_units: 3,
                allocated_units: 1,
            },
        );
        state.claims.insert(
            3,
            Claim {
                maximum_units: 1,
                allocated_units: 0,
            },
        );
        state.declared_maximum_units = 5;
        state.waiters.insert(
            1,
            Waiter {
                claim: 2,
                target_units: 3,
                kind: WaitKind::Growth,
                changed: Arc::new(Notify::new()),
            },
        );
        state.waiters.insert(
            2,
            Waiter {
                claim: 3,
                target_units: 1,
                kind: WaitKind::Begin,
                changed: Arc::new(Notify::new()),
            },
        );

        assert!(!safe_after_grant(&state, state.waiters.get(&1).unwrap(), 3));
        assert!(safe_after_grant(&state, state.waiters.get(&2).unwrap(), 3));
        assert_eq!(select_waiter(&state, 3), Some(2));
    }

    #[test]
    fn frame_compaction_preserves_multiline_data_without_a_second_payload_buffer() {
        let frame = b": comment\ndata: first\nevent: ignored\ndata: second\n".to_vec();
        assert_eq!(
            decode_sse_frame(frame).unwrap().as_deref(),
            Some("first\nsecond")
        );
    }

    #[test]
    fn frame_capacity_grows_geometrically_within_the_admitted_maximum() {
        let maximum = 8 * ADMISSION_UNIT_BYTES;
        assert_eq!(next_frame_capacity(0, 1, maximum), 1_024);
        assert_eq!(next_frame_capacity(0, 1, 17), 17);
        assert_eq!(next_frame_capacity(1_024, 1_025, 1_537), 1_537);
        assert_eq!(
            next_frame_capacity(
                2 * ADMISSION_UNIT_BYTES,
                2 * ADMISSION_UNIT_BYTES + 1,
                maximum
            ),
            4 * ADMISSION_UNIT_BYTES
        );
        assert_eq!(
            next_frame_capacity(
                4 * ADMISSION_UNIT_BYTES,
                4 * ADMISSION_UNIT_BYTES + 1,
                maximum
            ),
            8 * ADMISSION_UNIT_BYTES
        );
    }

    #[tokio::test]
    async fn physical_capacity_is_covered_until_the_completed_value_drops() {
        let pool = Arc::new(AdmissionPool::new(ADMISSION_UNIT_BYTES, 4));
        let mut admission = FrameAdmission::begin(pool.clone(), 2 * ADMISSION_UNIT_BYTES)
            .await
            .unwrap();
        let mut frame = Vec::new();
        for length in [1, 1_025, ADMISSION_UNIT_BYTES + 1] {
            prepare_frame_capacity(&mut frame, &mut admission, length).await;
            assert!(frame.capacity() >= length);
            assert!(frame.capacity() <= admission.allocated_units * ADMISSION_UNIT_BYTES);
        }
        let lease = admission.seal(frame.capacity());
        assert!(pool.lock().claims.is_empty());
        assert_eq!(pool.lock().fixed_units, lease.units);
        drop(frame);
        drop(lease);
        assert_eq!(pool.lock().fixed_units, 0);
    }

    #[tokio::test]
    async fn cancelled_waiter_removes_its_ticket_and_claim() {
        let pool = Arc::new(AdmissionPool::new(1, 1));
        let first = FrameAdmission::begin(Arc::clone(&pool), 1).await.unwrap();
        let lease = first.seal(1);
        let waiting = tokio::spawn({
            let pool = Arc::clone(&pool);
            async move { FrameAdmission::begin(pool, 1).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while pool.lock().waiters.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("second frame did not register its waiter");
        waiting.abort();
        match waiting.await {
            Err(error) => assert!(error.is_cancelled()),
            Ok(_) => panic!("aborted admission waiter completed"),
        }
        assert!(pool.lock().waiters.is_empty());
        assert!(pool.lock().claims.is_empty());

        drop(lease);
        let replacement = FrameAdmission::begin(Arc::clone(&pool), 1)
            .await
            .expect("cancelled waiter retained admission");
        drop(replacement);
    }

    #[test]
    fn unfinished_claim_count_has_an_exact_bound() {
        let pool = AdmissionPool::new(1, MAXIMUM_ADMISSION_CLAIMS + 1);
        for _ in 0..MAXIMUM_ADMISSION_CLAIMS {
            pool.register_claim(1).unwrap();
        }
        let error = pool.register_claim(1).expect_err("claim capacity");
        assert_eq!(error.code(), "sse.admission_capacity");
    }

    #[tokio::test]
    async fn sealed_actual_units_remain_fixed_until_the_value_drops() {
        let pool = Arc::new(AdmissionPool::new(1, 3));
        let mut first = FrameAdmission::begin(Arc::clone(&pool), 2).await.unwrap();
        first.ensure_bytes(2).await;
        let mut second = FrameAdmission::begin(Arc::clone(&pool), 2).await.unwrap();
        let lease = first.seal(2);
        assert_eq!(pool.lock().fixed_units, 2);
        assert_eq!(pool.lock().claims.len(), 1);
        let growth = tokio::spawn(async move {
            second.ensure_bytes(2).await;
            second
        });
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while pool.lock().waiters.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("growth did not wait behind the sealed value");
        assert!(!growth.is_finished());
        drop(lease);
        let second = growth.await.unwrap();
        assert_eq!(pool.lock().fixed_units, 0);
        drop(second);
    }
}
