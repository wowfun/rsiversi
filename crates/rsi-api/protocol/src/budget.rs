use crate::{ApiError, MAXIMUM_API_BYTES, Result};
use arrayvec::ArrayVec;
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
        self.0.used.load(Ordering::Acquire)
    }
    /// Returns the configured maximum.
    pub fn limit(&self) -> usize {
        self.0.limit
    }
    /// Acquires ownership before allocation; it never waits while holding input.
    pub fn reserve(&self, bytes: usize) -> Result<ByteReservation> {
        self.reserve_capacity(bytes, bytes)
    }
    fn reserve_capacity(&self, required: usize, preferred: usize) -> Result<ByteReservation> {
        let bytes = self.charge(required, preferred)?;
        Ok(self.reservation(bytes))
    }
    fn reservation(&self, bytes: usize) -> ByteReservation {
        ByteReservation {
            budget: Some(self.clone()),
            bytes,
            retention: RetainedGuards::default(),
        }
    }
    // An exact allocation and a growth request share the same atomic admission.
    // Contention can change whether spare capacity fits, so choose it inside the update.
    fn charge(&self, required: usize, preferred: usize) -> Result<usize> {
        rsi_counters::observe!(Budgets);
        if required == 0 {
            return Ok(0);
        }
        let mut grant = required;
        self.0
            .used
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                let available = self.0.limit - used;
                if required > available {
                    return None;
                }
                grant = if preferred <= available {
                    preferred
                } else {
                    required
                };
                Some(used + grant)
            })
            .map_err(|_| ApiError::Capacity)?;
        Ok(grant)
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
        ByteAccumulator::new(self, maximum)?.encode(&[], value, ByteReceiver::finish_compact)
    }
    /// Encodes one transport frame. The byte maximum includes the prefix.
    /// Hold the reservation until the transport takes ownership or the unsent frame drops.
    pub fn encode_frame<T: Serialize + ?Sized>(
        &self,
        prefix: &[u8],
        value: &T,
        maximum: usize,
    ) -> Result<(Box<[u8]>, ByteReservation)> {
        ByteAccumulator::new(self, maximum)?.encode(prefix, value, |mut receiver| {
            let frame = receiver.data.into_boxed_slice();
            receiver.reservation.shrink(frame.len())?;
            Ok((frame, receiver.reservation))
        })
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
    retention: RetainedGuards,
}

type Owners = smallvec::SmallVec<[Arc<dyn Send + Sync>; 2]>;

/// Flat resource ownership shared by clones until the next attachment.
#[derive(Clone, Default)]
pub struct RetainedGuards(Option<Arc<Owners>>);

impl RetainedGuards {
    /// Keeps this guard alive with the existing owners and any subsequent clones.
    pub fn push<T: Send + 'static>(&mut self, guard: T) {
        let owner = Arc::new(sync_wrapper::SyncWrapper::new(guard));
        Arc::make_mut(self.0.get_or_insert_with(Default::default)).push(owner);
    }

    /// Whether the value has no attached resource owners.
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl fmt::Debug for RetainedGuards {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RetainedGuards")
    }
}

impl ByteReservation {
    /// Transfers exact-length admission from another resource owner without a
    /// second pool. Acquire the guard before allocating; the API limit still applies.
    /// Shrinking the byte ceiling does not change the external guard's charge.
    pub fn from_retention<T: Send + 'static>(bytes: usize, guard: T) -> Result<Self> {
        if bytes > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid("API read exceeds 64 MiB".into()));
        }
        Ok(Self {
            budget: None,
            bytes,
            retention: RetainedGuards::default(),
        }
        .with_retention(guard))
    }
    /// Pins opaque admission through split, worker ownership and retained storage.
    #[must_use]
    pub fn with_retention<T: Send + 'static>(mut self, guard: T) -> Self {
        self.retention.push(guard);
        self
    }
    fn grow(&mut self, required: usize, preferred: usize) -> Result<()> {
        let pool = self
            .budget
            .as_ref()
            .expect("accumulator has pool admission");
        self.bytes += pool.charge(required - self.bytes, preferred - self.bytes)?;
        Ok(())
    }
    /// Returns the admitted byte ceiling.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    /// Splits off ownership without acquiring more bytes or allocating a payload.
    pub fn split(&mut self, bytes: usize) -> Result<Self> {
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
        self.shrink(source.len())?;
        Ok(ByteReceiver {
            data: source.to_vec(),
            reservation: self,
        }
        .finish())
    }
    /// Moves a bounded allocation into this reservation without copying.
    ///
    /// Reserve before allocating a new buffer or before taking ownership from
    /// another bounded producer. Its full capacity remains charged until the last owner drops.
    pub fn retain_vec(mut self, data: Vec<u8>) -> Result<RetainedBytes> {
        self.shrink(data.capacity())?;
        Ok(ByteReceiver {
            data,
            reservation: self,
        }
        .finish())
    }
    /// Shares a separately bounded immutable allocation, charging its full capacity
    /// until this reader's last clone or slice drops.
    pub fn retain_shared_vec(mut self, data: Arc<Vec<u8>>) -> Result<RetainedBytes> {
        struct Reader {
            data: Arc<Vec<u8>>,
            _reservation: ByteReservation,
        }
        impl AsRef<[u8]> for Reader {
            fn as_ref(&self) -> &[u8] {
                &self.data
            }
        }
        let capacity = data.capacity();
        self.shrink(capacity)?;
        Ok(RetainedBytes(
            Bytes::from_owner(Reader {
                data,
                _reservation: self,
            }),
            capacity,
            RetainedGuards::default(),
        ))
    }
    /// Encodes in a single pass under the original reservation and retains the allocated capacity.
    pub fn encode<T: Serialize + ?Sized>(self, value: &T) -> Result<RetainedBytes> {
        ByteAccumulator {
            maximum: self.bytes,
            pool_limit: self.bytes,
            receiver: ByteReceiver {
                reservation: self,
                data: Vec::new(),
            },
        }
        .encode(&[], value, ByteReceiver::finish_compact)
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
    if maximum > MAXIMUM_API_BYTES {
        return Err(ApiError::Invalid(
            "encoded API maximum exceeds 64 MiB".into(),
        ));
    }
    let mut sink = JsonSink {
        maximum,
        written: 0,
        output: None,
    };
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(&mut sink, value)
        .map_err(|error| ApiError::Invalid(error.to_string()))?;
    Ok(sink.written)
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
        if maximum > MAXIMUM_API_BYTES {
            return Err(ApiError::Invalid(
                "API accumulator maximum exceeds 64 MiB".into(),
            ));
        }
        Ok(Self {
            receiver: budget.reservation(0).receive(),
            maximum,
            pool_limit: budget.limit(),
        })
    }
    /// Admits growth before allocating or copying, without waiting for capacity.
    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
        let len = self.receiver.data.len();
        if chunk.len() > self.maximum - len {
            return Err(ApiError::Invalid(
                "received API payload exceeds its maximum".into(),
            ));
        }
        self.make_room(len + chunk.len())?;
        self.receiver.data.extend_from_slice(chunk);
        Ok(())
    }
    fn make_room(&mut self, required: usize) -> Result<()> {
        let receiver = &mut self.receiver;
        if required <= receiver.data.capacity() {
            return Ok(());
        }
        let preferred = required
            .next_power_of_two()
            .min(self.maximum)
            .min(self.pool_limit);
        if required > receiver.reservation.bytes {
            receiver.reservation.grow(required, preferred)?;
        }
        let capacity = preferred.min(receiver.reservation.bytes);
        receiver
            .data
            .try_reserve_exact(capacity - receiver.data.len())
            .map_err(|_| ApiError::Capacity)?;
        if receiver.data.capacity() > receiver.reservation.bytes {
            return Err(ApiError::Capacity);
        }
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

impl Write for ByteReceiver {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        self.write_all(chunk)?;
        Ok(chunk.len())
    }

    fn write_all(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.append(chunk).map_err(io::Error::other)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ByteReceiver {
    /// Appends one transport fragment within the originally admitted capacity.
    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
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
        RetainedBytes(Bytes::from_owner(self), capacity, RetainedGuards::default())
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
        let mut reservation = destination.reserve_capacity(self.data.len(), capacity)?;
        reservation.retention = std::mem::take(&mut self.reservation.retention);
        if reservation.bytes < capacity {
            return reservation.copy(&self.data);
        }
        self.reservation = reservation;
        Ok(self.finish())
    }
}

impl Drop for ByteReservation {
    fn drop(&mut self) {
        if self.bytes != 0
            && let Some(budget) = &self.budget
        {
            budget.0.used.fetch_sub(self.bytes, Ordering::AcqRel);
        }
    }
}

impl AsRef<[u8]> for ByteReceiver {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

/// Immutable bytes whose last clone or slice owns their allocation's reservation.
#[derive(Clone)]
pub struct RetainedBytes(Bytes, usize, RetainedGuards);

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
        self.1
    }
    /// Retains an already acquired resource guard through byte clones, slices and
    /// transport transfer. Does not copy data or replace its byte reservation.
    #[must_use]
    pub fn with_retention<T: Send + 'static>(mut self, guard: T) -> Self {
        self.2.push(guard);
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
            if start == end {
                RetainedGuards::default()
            } else {
                self.2.clone()
            },
        ))
    }
    /// Transfers the buffer to a byte-oriented transport without losing its owner.
    pub fn into_bytes(self) -> Bytes {
        struct Owner {
            data: Bytes,
            _retention: RetainedGuards,
        }
        impl AsRef<[u8]> for Owner {
            fn as_ref(&self) -> &[u8] {
                &self.data
            }
        }
        if self.2.is_empty() {
            self.0
        } else {
            Bytes::from_owner(Owner {
                data: self.0,
                _retention: self.2,
            })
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

const ENCODE_STACK_BUFFER_BYTES: usize = 4096;

struct Encoder {
    body: ByteAccumulator,
    pending: ArrayVec<u8, ENCODE_STACK_BUFFER_BYTES>,
    error: Option<ApiError>,
}

impl ByteAccumulator {
    fn encode<T: Serialize + ?Sized, R>(
        self,
        prefix: &[u8],
        value: &T,
        finish: impl FnOnce(ByteReceiver) -> Result<R>,
    ) -> Result<R> {
        let maximum = self.maximum;
        let mut encoder = Encoder {
            body: self,
            pending: ArrayVec::new(),
            error: None,
        };
        let mut sink = JsonSink {
            written: 0,
            maximum,
            output: Some(&mut encoder),
        };
        rsi_counters::observe!(Serialization);
        if let Err(error) = sink
            .write_all(prefix)
            .map_err(serde_json::Error::io)
            .and_then(|()| serde_json::to_writer(&mut sink, value))
        {
            return Err(encoder
                .error
                .unwrap_or_else(|| ApiError::Invalid(error.to_string())));
        }
        if encoder.body.receiver.data.is_empty() {
            let receiver = &mut encoder.body.receiver;
            let len = encoder.pending.len();
            if receiver.reservation.bytes < len {
                receiver.reservation.grow(len, len)?;
            }
            receiver.data = encoder.pending.to_vec();
        } else {
            encoder.body.append(&encoder.pending)?;
        }
        finish(encoder.body.receiver)
    }
}

impl Encoder {
    fn append(&mut self, chunk: &[u8], required: usize) -> Result<()> {
        let data = &mut self.body.receiver.data;
        if required <= data.capacity() {
            data.extend_from_slice(chunk);
            return Ok(());
        }
        if required > self.body.pool_limit {
            return Err(ApiError::Capacity);
        }
        if self.pending.try_extend_from_slice(chunk).is_ok() {
            return Ok(());
        }
        self.body.make_room(required)?;
        let data = &mut self.body.receiver.data;
        data.extend_from_slice(&self.pending);
        self.pending.clear();
        data.extend_from_slice(chunk);
        Ok(())
    }
}

// Keep one serde writer type for both encoding and measurement. A counter
// borrows no destination and needs no stack buffer.
struct JsonSink<'a> {
    written: usize,
    maximum: usize,
    output: Option<&'a mut Encoder>,
}
impl Write for JsonSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.maximum - self.written {
            return Err(io::Error::other("encoded API payload exceeds its bound"));
        }
        self.written += bytes.len();
        if let Some(output) = &mut self.output {
            output.append(bytes, self.written).map_err(|error| {
                output.error = Some(error);
                io::Error::other("API payload encoding failed")
            })?;
        }
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
