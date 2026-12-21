use crate::{ApiError, MAXIMUM_API_BYTES, Result};
use bytes::Bytes;
use serde::Serialize;
use std::fmt;
use std::io::{self, Write};
use std::ops::{Bound, RangeBounds};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
struct Budget {
    limit: usize,
    used: AtomicUsize,
}

/// Non-queuing byte admission shared by one explicit resource owner.
#[derive(Clone, Debug)]
pub struct ByteBudget(Arc<Budget>);

impl Default for ByteBudget {
    /// Creates the standard 64 MiB retention pool without a fallible configuration.
    fn default() -> Self {
        rsi_counters::observe!(Budgets);
        Self(Arc::new(Budget {
            limit: MAXIMUM_API_BYTES,
            used: AtomicUsize::new(0),
        }))
    }
}

impl ByteBudget {
    /// Creates a bounded pool; zero-sized pools are useful for no-body operations.
    pub fn new(limit: usize) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if limit > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid("API byte budget exceeds 64 MiB".into()));
        }
        Ok(Self(Arc::new(Budget {
            limit,
            used: AtomicUsize::new(0),
        })))
    }
    /// Returns bytes still owned by reservations or retained buffers.
    pub fn used(&self) -> usize {
        rsi_counters::observe!(Budgets);
        self.0.used.load(Ordering::Acquire)
    }
    /// Returns the configured maximum.
    pub fn limit(&self) -> usize {
        self.0.limit
    }
    /// Acquires ownership before allocation; it never waits while holding input.
    pub fn reserve(&self, bytes: usize) -> Result<ByteReservation> {
        rsi_counters::observe!(Budgets);
        if bytes != 0 {
            self.0
                .used
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                    used.checked_add(bytes)
                        .filter(|next| rsi_counters::observe!(Budgets, *next <= self.0.limit))
                })
                .map_err(|_| ApiError::Capacity)?;
        }
        Ok(ByteReservation {
            budget: Some(self.clone()),
            bytes,
            retention: None,
        })
    }
    /// Reserves then copies a bounded external payload.
    pub fn copy(&self, source: &[u8]) -> Result<RetainedBytes> {
        self.reserve(source.len())?.copy(source)
    }
    /// Encodes JSON in a single bounded pass without a counting dry-run.
    pub fn encode<T: Serialize + ?Sized>(
        &self,
        value: &T,
        maximum: usize,
    ) -> Result<RetainedBytes> {
        rsi_counters::observe!(Budgets);
        if maximum > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid(
                "API accumulator maximum exceeds 64 MiB".into(),
            ));
        }
        let mut sink = JsonSink::Accumulate(AccumulatorWriter {
            budget: self,
            maximum,
            pool_limit: self.limit(),
            stack: [0u8; ENCODE_STACK_BUFFER_BYTES],
            buffered: 0,
            written: 0,
            accumulator: None,
            error: None,
        });
        rsi_counters::observe!(Serialization);
        let encoded = serde_json::to_writer(&mut sink, value);
        let JsonSink::Accumulate(mut writer) = sink else {
            unreachable!("accumulate sink variant");
        };
        if let Err(err) = encoded {
            return Err(writer
                .error
                .take()
                .unwrap_or_else(|| ApiError::Invalid(err.to_string())));
        }
        writer.finish()
    }
}

/// One-shot allocation authority retained by an owned read worker until its
/// validated length is known. Construction does not acquire byte credit.
pub struct ByteAdmission(Box<dyn FnOnce(usize) -> Result<ByteReservation> + Send>);
impl fmt::Debug for ByteAdmission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("deferred byte admission")
    }
}
impl ByteAdmission {
    /// Supplies explicit allocation authority and its captured resource owner.
    pub fn new<F>(reserve: F) -> Self
    where
        F: FnOnce(usize) -> Result<ByteReservation> + Send + 'static,
    {
        Self(Box::new(reserve))
    }
    /// Admits a validated length before allocation, without a waiting queue.
    pub fn reserve(self, bytes: usize) -> Result<ByteReservation> {
        rsi_counters::observe!(Budgets);
        if bytes > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid("API read exceeds 64 MiB".into()));
        }
        let reservation = (self.0)(bytes)?;
        if reservation.bytes() != bytes {
            return Err(ApiError::Invalid(
                "read admission must equal its requested length".into(),
            ));
        }
        Ok(reservation)
    }
}
impl From<ByteBudget> for ByteAdmission {
    fn from(budget: ByteBudget) -> Self {
        Self::new(move |bytes| budget.reserve(bytes))
    }
}

/// Exclusive byte ownership awaiting transfer into a retained buffer.
#[derive(Debug)]
pub struct ByteReservation {
    budget: Option<ByteBudget>,
    bytes: usize,
    retention: Option<Retentions>,
}

#[derive(Clone)]
struct OpaqueRetention {
    _owner: Arc<dyn Send + Sync>,
}
impl fmt::Debug for OpaqueRetention {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("retained owner")
    }
}

// Copy-on-write membership keeps new guards off existing siblings; each guard
// is a flat shared owner, so attachment depth cannot become destructor depth.
#[derive(Clone, Debug, Default)]
struct Retentions(Arc<Vec<OpaqueRetention>>);
impl Retentions {
    fn push(&mut self, owner: Arc<dyn Send + Sync>) {
        Arc::make_mut(&mut self.0).push(OpaqueRetention { _owner: owner });
    }
}

impl ByteReservation {
    /// Transfers exact-length admission from another resource owner without a
    /// second pool. Acquire the guard before allocating; the API limit still applies.
    /// Shrinking the byte ceiling does not change the external guard's charge.
    pub fn from_retention<T: Send + Sync + 'static>(bytes: usize, guard: T) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if bytes > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid("API read exceeds 64 MiB".into()));
        }
        Ok(Self {
            budget: None,
            bytes,
            retention: Some(Retentions(Arc::new(vec![OpaqueRetention {
                _owner: Arc::new(guard),
            }]))),
        })
    }
    /// Pins opaque admission through split, worker ownership and retained storage.
    #[must_use]
    pub fn with_retention<T: Send + Sync + 'static>(mut self, guard: T) -> Self {
        self.retention
            .get_or_insert_with(Retentions::default)
            .push(Arc::new(guard));
        self
    }
    fn grow(&mut self, bytes: usize) -> Result<()> {
        rsi_counters::observe!(Budgets);
        // Only ByteAccumulator calls grow; its private constructor always uses a pool.
        let mut additional = self
            .budget
            .as_ref()
            .expect("accumulator has pool admission")
            .reserve(bytes - self.bytes)?;
        self.bytes = bytes;
        additional.bytes = 0;
        Ok(())
    }
    /// Returns the admitted byte ceiling.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    /// Splits off ownership without acquiring more bytes or allocating a payload.
    pub fn split(&mut self, bytes: usize) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if bytes > self.bytes {
            return Err(ApiError::Invalid("split exceeds byte reservation".into()));
        }
        self.bytes -= bytes;
        Ok(Self {
            budget: self.budget.clone(),
            bytes,
            retention: self.retention.clone(),
        })
    }
    /// Starts a bounded incoming body after admission, before allocating its storage.
    pub fn receive(self) -> ByteReceiver {
        ByteReceiver {
            data: Vec::with_capacity(self.bytes),
            reservation: self,
        }
    }
    /// Reduces a conservative reservation after the exact size is known.
    pub fn shrink(&mut self, bytes: usize) -> Result<()> {
        rsi_counters::observe!(Budgets);
        if bytes > self.bytes {
            return Err(ApiError::Invalid("cannot grow a byte reservation".into()));
        }
        if bytes < self.bytes
            && let Some(budget) = &self.budget
        {
            budget
                .0
                .used
                .fetch_sub(self.bytes - bytes, Ordering::AcqRel);
        }
        self.bytes = bytes;
        Ok(())
    }
    /// Copies within the admitted limit and transfers ownership to immutable bytes.
    pub fn copy(mut self, source: &[u8]) -> Result<RetainedBytes> {
        if source.len() != self.bytes {
            self.shrink(source.len())?;
        }
        let data = source.to_vec();
        let capacity = data.capacity();
        Ok(RetainedBytes(
            Bytes::from_owner(BufferOwner {
                data,
                _reservation: self,
            }),
            capacity,
            None,
        ))
    }
    /// Moves a bounded allocation into this reservation without copying.
    ///
    /// Reserve before allocating a new buffer or before taking ownership from
    /// another bounded producer. Its full capacity remains charged until the last owner drops.
    pub fn retain_vec(mut self, data: Vec<u8>) -> Result<RetainedBytes> {
        self.shrink(data.capacity())?;
        let capacity = data.capacity();
        Ok(RetainedBytes(
            Bytes::from_owner(BufferOwner {
                data,
                _reservation: self,
            }),
            capacity,
            None,
        ))
    }
    /// Encodes in a single pass under the original reservation and retains the allocated capacity.
    pub fn encode<T: Serialize + ?Sized>(self, value: &T) -> Result<RetainedBytes> {
        rsi_counters::observe!(Budgets);
        let mut sink = JsonSink::Encode(Encoder {
            stack: [0u8; ENCODE_STACK_BUFFER_BYTES],
            buffered: 0,
            bytes: Vec::new(),
            maximum: self.bytes,
        });
        rsi_counters::observe!(Serialization);
        serde_json::to_writer(&mut sink, value)
            .map_err(|error| ApiError::Invalid(error.to_string()))?;
        let JsonSink::Encode(writer) = sink else {
            unreachable!("encode sink variant");
        };
        let bytes = writer.finish();
        if bytes.capacity() <= self.bytes {
            self.retain_vec(bytes)
        } else {
            self.copy(&bytes)
        }
    }
}

fn compact(data: &mut Vec<u8>) {
    if data.capacity() - data.len() > 4096.max(data.len() / 4) {
        data.shrink_to_fit();
    }
}

/// Counts JSON bytes up to a bounded maximum without allocating an encoded payload.
pub fn measure_json<T: Serialize + ?Sized>(value: &T, maximum: usize) -> Result<usize> {
    rsi_counters::observe!(Counting);
    rsi_counters::observe!(Budgets);
    if maximum > MAXIMUM_API_BYTES {
        return Err(ApiError::Invalid(
            "encoded API maximum exceeds 64 MiB".into(),
        ));
    }
    let mut sink = JsonSink::Count(Counter { bytes: 0, maximum });
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(&mut sink, value)
        .map_err(|error| ApiError::Invalid(error.to_string()))?;
    let JsonSink::Count(count) = sink else {
        unreachable!("count sink variant");
    };
    Ok(count.bytes)
}

/// Admitted body storage with no unbounded growth path.
#[derive(Debug)]
pub struct ByteReceiver {
    data: Vec<u8>,
    reservation: ByteReservation,
}

/// Incrementally admitted storage for an incoming payload without a known length.
#[derive(Debug)]
pub struct ByteAccumulator {
    receiver: ByteReceiver,
    maximum: usize,
    pool_limit: usize,
}

impl ByteAccumulator {
    /// Starts empty, with independent per-payload and shared receiving bounds.
    pub fn new(budget: &ByteBudget, maximum: usize) -> Result<Self> {
        rsi_counters::observe!(Budgets);
        if maximum > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid(
                "API accumulator maximum exceeds 64 MiB".into(),
            ));
        }
        Ok(Self {
            receiver: budget.reserve(0)?.receive(),
            maximum,
            pool_limit: budget.limit(),
        })
    }
    /// Admits growth before allocating or copying, without waiting for capacity.
    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
        let receiver = &mut self.receiver;
        rsi_counters::observe!(Budgets);
        if chunk.len() > self.maximum.saturating_sub(receiver.data.len()) {
            return Err(ApiError::Invalid(
                "received API payload exceeds its maximum".into(),
            ));
        }
        let required = receiver.data.len() + chunk.len();
        if required > receiver.reservation.bytes {
            let preferred = required
                .next_power_of_two()
                .min(self.maximum)
                .min(self.pool_limit);
            // Spare capacity is an optimization, never a reason to reject bytes
            // that still fit the shared receiving pool.
            if preferred < required || receiver.reservation.grow(preferred).is_err() {
                receiver.reservation.grow(required)?;
            }
            receiver
                .data
                .try_reserve_exact(receiver.reservation.bytes - receiver.data.len())
                .map_err(|_| ApiError::Capacity)?;
            rsi_counters::observe!(Budgets);
            if receiver.data.capacity() > receiver.reservation.bytes {
                return Err(ApiError::Capacity);
            }
        }
        receiver.data.extend_from_slice(chunk);
        Ok(())
    }
    /// Compacts completed storage and transfers it under destination admission.
    pub fn finish_into(self, destination: &ByteBudget) -> Result<RetainedBytes> {
        self.receiver.finish_into(destination)
    }
    /// Completes storage in the receiving pool, releasing unused capacity.
    pub fn finish_compact(self) -> Result<RetainedBytes> {
        self.receiver.finish_compact()
    }
}

impl ByteReceiver {
    /// Appends one transport fragment within the originally admitted capacity.
    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
        rsi_counters::observe!(Budgets);
        if chunk.len() > self.reservation.bytes.saturating_sub(self.data.len()) {
            return Err(ApiError::Invalid(
                "received API body exceeds its reservation".into(),
            ));
        }
        self.data.extend_from_slice(chunk);
        Ok(())
    }
    /// Transfers storage without copying, retaining the complete allocated capacity.
    pub fn finish(self) -> RetainedBytes {
        let capacity = self.data.capacity();
        RetainedBytes(
            Bytes::from_owner(BufferOwner {
                data: self.data,
                _reservation: self.reservation,
            }),
            capacity,
            None,
        )
    }
    /// Trims excessive slack before handing off a completed variable-length body.
    ///
    /// The maximum reservation covers compaction; only the remaining capacity is
    /// transferred. This accounts retained storage, not allocator-internal RSS peaks.
    pub fn finish_compact(mut self) -> Result<RetainedBytes> {
        compact(&mut self.data);
        self.reservation.shrink(self.data.capacity())?;
        Ok(self.finish())
    }
    /// Moves completed storage to a new owner after acquiring its bounded admission.
    /// Source ownership remains held during compaction and destination admission.
    pub fn finish_into(mut self, destination: &ByteBudget) -> Result<RetainedBytes> {
        compact(&mut self.data);
        let capacity = self.data.capacity();
        let mut reservation = match destination.reserve(capacity) {
            Ok(reservation) => reservation,
            Err(ApiError::Capacity) if capacity > self.data.len() => {
                // A smaller receiving pool can still accept the exact payload.
                let mut exact = destination.reserve(self.data.len())?;
                exact.retention = self.reservation.retention.take();
                return exact.copy(&self.data);
            }
            Err(error) => return Err(error),
        };
        reservation.retention = self.reservation.retention.take();
        self.reservation = reservation;
        Ok(self.finish())
    }
}

impl Drop for ByteReservation {
    fn drop(&mut self) {
        rsi_counters::observe!(Budgets);
        if self.bytes != 0
            && let Some(budget) = &self.budget
        {
            budget.0.used.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

struct BufferOwner {
    data: Vec<u8>,
    _reservation: ByteReservation,
}
impl AsRef<[u8]> for BufferOwner {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

/// Immutable bytes whose last clone or slice owns their allocation's reservation.
#[derive(Clone)]
pub struct RetainedBytes(Bytes, usize, Option<Retentions>);

impl PartialEq for RetainedBytes {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for RetainedBytes {}
impl std::ops::Deref for RetainedBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl RetainedBytes {
    /// Complete backing allocation weight, including unused capacity.
    /// Opaque retention guards are not included in this weight.
    pub fn allocation_weight(&self) -> usize {
        rsi_counters::observe!(Budgets);
        self.1
    }
    /// Retains an already acquired resource guard through byte clones, slices and
    /// transport transfer. Does not copy data or replace its byte reservation.
    #[must_use]
    pub fn with_retention<T: Send + 'static>(mut self, guard: T) -> Self {
        self.2
            .get_or_insert_with(Retentions::default)
            .push(Arc::new(std::sync::Mutex::new(guard)));
        self
    }
    /// Returns a checked slice. Nonempty slices retain the complete allocation
    /// and attached guard; empty slices retain neither. Siblings are unaffected.
    pub fn slice(&self, range: impl RangeBounds<usize>) -> Result<Self> {
        let start = match range.start_bound() {
            Bound::Included(&start) => start,
            Bound::Excluded(&start) => start
                .checked_add(1)
                .ok_or_else(|| ApiError::Invalid("slice start overflow".into()))?,
            Bound::Unbounded => 0,
        };
        let end = match range.end_bound() {
            Bound::Included(&end) => end
                .checked_add(1)
                .ok_or_else(|| ApiError::Invalid("slice end overflow".into()))?,
            Bound::Excluded(&end) => end,
            Bound::Unbounded => self.0.len(),
        };
        if start > end || end > self.0.len() {
            return Err(ApiError::Invalid("slice is outside retained bytes".into()));
        }
        Ok(Self(
            self.0.slice(start..end),
            if start == end { 0 } else { self.1 },
            if start == end { None } else { self.2.clone() },
        ))
    }
    /// Transfers the buffer to a byte-oriented transport without losing its owner.
    pub fn into_bytes(self) -> Bytes {
        struct Owner {
            data: Bytes,
            _retention: Retentions,
        }
        impl AsRef<[u8]> for Owner {
            fn as_ref(&self) -> &[u8] {
                &self.data
            }
        }
        if let Some(retention) = self.2 {
            Bytes::from_owner(Owner {
                data: self.0,
                _retention: retention,
            })
        } else {
            self.0
        }
    }
    /// Borrows the exact immutable payload.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    /// Returns payload length, which may be less than its retained allocation.
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// Whether this view is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
impl AsRef<[u8]> for RetainedBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}
impl fmt::Debug for RetainedBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RetainedBytes")
            .field("bytes", &self.len())
            .finish()
    }
}

enum JsonSink<'a> {
    Accumulate(AccumulatorWriter<'a>),
    Encode(Encoder),
    Count(Counter),
}
impl Write for JsonSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Accumulate(writer) => writer.write_chunk(bytes),
            Self::Encode(writer) => writer.write_chunk(bytes),
            Self::Count(writer) => writer.write_chunk(bytes),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Counter {
    bytes: usize,
    maximum: usize,
}
impl Counter {
    fn write_chunk(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .filter(|next| *next <= self.maximum)
            .ok_or_else(|| io::Error::other("encoded API payload exceeds its bound"))?;
        Ok(bytes.len())
    }
}
const ENCODE_STACK_BUFFER_BYTES: usize = 4096;

struct AccumulatorWriter<'a> {
    budget: &'a ByteBudget,
    maximum: usize,
    pool_limit: usize,
    stack: [u8; ENCODE_STACK_BUFFER_BYTES],
    buffered: usize,
    written: usize,
    accumulator: Option<ByteAccumulator>,
    error: Option<ApiError>,
}
impl AccumulatorWriter<'_> {
    fn flush_stack(&mut self) -> io::Result<()> {
        if self.buffered == 0 {
            return Ok(());
        }
        let acc = match &mut self.accumulator {
            Some(acc) => acc,
            None => match ByteAccumulator::new(self.budget, self.maximum) {
                Ok(acc) => self.accumulator.insert(acc),
                Err(err) => {
                    self.error = Some(err);
                    return Err(io::Error::other("API payload encoding failed"));
                }
            },
        };
        if let Err(err) = acc.append(&self.stack[..self.buffered]) {
            self.error = Some(err);
            return Err(io::Error::other("API payload encoding failed"));
        }
        self.buffered = 0;
        Ok(())
    }
    fn finish(mut self) -> Result<RetainedBytes> {
        if let Some(mut acc) = self.accumulator.take() {
            if self.buffered > 0 {
                acc.append(&self.stack[..self.buffered])?;
            }
            acc.finish_compact()
        } else {
            self.budget.copy(&self.stack[..self.buffered])
        }
    }
}
impl AccumulatorWriter<'_> {
    fn write_chunk(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(next) = self.written.checked_add(bytes.len()) else {
            self.error = Some(ApiError::Invalid(
                "received API payload exceeds its maximum".into(),
            ));
            return Err(io::Error::other("API payload encoding failed"));
        };
        if next > self.maximum {
            self.error = Some(ApiError::Invalid(
                "received API payload exceeds its maximum".into(),
            ));
            return Err(io::Error::other("API payload encoding failed"));
        }
        if next > self.pool_limit {
            self.error = Some(ApiError::Capacity);
            return Err(io::Error::other("API payload encoding failed"));
        }
        if self.buffered + bytes.len() <= ENCODE_STACK_BUFFER_BYTES {
            self.stack[self.buffered..self.buffered + bytes.len()].copy_from_slice(bytes);
            self.buffered += bytes.len();
            self.written = next;
            return Ok(bytes.len());
        }
        self.flush_stack()?;
        if bytes.len() <= ENCODE_STACK_BUFFER_BYTES {
            self.stack[..bytes.len()].copy_from_slice(bytes);
            self.buffered = bytes.len();
            self.written = next;
            return Ok(bytes.len());
        }
        let acc = match &mut self.accumulator {
            Some(acc) => acc,
            None => match ByteAccumulator::new(self.budget, self.maximum) {
                Ok(acc) => self.accumulator.insert(acc),
                Err(err) => {
                    self.error = Some(err);
                    return Err(io::Error::other("API payload encoding failed"));
                }
            },
        };
        if let Err(err) = acc.append(bytes) {
            self.error = Some(err);
            return Err(io::Error::other("API payload encoding failed"));
        }
        self.written = next;
        Ok(bytes.len())
    }
}
struct Encoder {
    stack: [u8; ENCODE_STACK_BUFFER_BYTES],
    buffered: usize,
    bytes: Vec<u8>,
    maximum: usize,
}
impl Encoder {
    fn push_vec(&mut self, chunk: &[u8]) {
        let spare = self.bytes.capacity() - self.bytes.len();
        if spare < chunk.len() {
            let needed = self.bytes.len() + chunk.len();
            let target_cap = self
                .bytes
                .capacity()
                .max(64)
                .saturating_mul(2)
                .max(needed)
                .min(self.maximum);
            self.bytes.reserve_exact(target_cap - self.bytes.len());
        }
        self.bytes.extend_from_slice(chunk);
        debug_assert!(self.bytes.capacity() <= self.maximum);
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bytes.is_empty() {
            let mut exact = Vec::new();
            exact.reserve_exact(self.buffered);
            exact.extend_from_slice(&self.stack[..self.buffered]);
            return exact;
        }
        if self.buffered > 0 {
            let chunk = self.stack;
            self.push_vec(&chunk[..self.buffered]);
        }
        compact(&mut self.bytes);
        self.bytes
    }
}
impl Encoder {
    fn write_chunk(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let used = self.bytes.len() + self.buffered;
        if bytes.len() > self.maximum.saturating_sub(used) {
            return Err(io::Error::other(
                "encoded API payload exceeds its reservation",
            ));
        }
        if self.buffered + bytes.len() <= ENCODE_STACK_BUFFER_BYTES {
            self.stack[self.buffered..self.buffered + bytes.len()].copy_from_slice(bytes);
            self.buffered += bytes.len();
            return Ok(bytes.len());
        }
        if self.buffered > 0 {
            let chunk = self.stack;
            let len = self.buffered;
            self.buffered = 0;
            self.push_vec(&chunk[..len]);
        }
        if bytes.len() <= ENCODE_STACK_BUFFER_BYTES {
            self.stack[..bytes.len()].copy_from_slice(bytes);
            self.buffered = bytes.len();
        } else {
            self.push_vec(bytes);
        }
        Ok(bytes.len())
    }
}
