//! Bounded snapshot and follower streams, independent of transcript retention.
use super::{
    Arc, Attachment, BTreeMap, Chunk, Duration, Follower, MAXIMUM_ATTACHMENTS,
    MAXIMUM_FOLLOWER_BYTES, MAXIMUM_OUTPUT_PAGE_BYTES, OutputPage, OwnedSemaphorePermit, Phase,
    PtyError, Result, Semaphore, Size, Snapshot, Term, TermState, Terminal, VecDeque, lock, native,
    reserve, screen_bytes, snapshot, snapshot_bytes, unavailable,
};
// A snapshot is shared only by followers within this locked terminal. A slow
// follower refreshes its shared group so the old reservation can be recycled.
struct SnapshotReplacement {
    followers: Vec<String>,
    permit: OwnedSemaphorePermit,
    maximum: usize,
    retained: Vec<Arc<Snapshot>>,
}
impl SnapshotReplacement {
    fn reserve(
        state: &TermState,
        budget: &Arc<Semaphore>,
        size: Size,
        group: Option<*const Snapshot>,
    ) -> Result<Self> {
        let maximum = snapshot_bytes(size)?;
        let mut snapshots = BTreeMap::new();
        let mut followers = Vec::new();
        for (id, follower) in &state.followers {
            let key = Arc::as_ptr(&follower.snapshot);
            if group.is_some_and(|group| group != key) {
                continue;
            }
            follower
                .stream_epoch
                .checked_add(1)
                .ok_or(PtyError::Capacity)?;
            followers.push(id.clone());
            let entry = snapshots.entry(key).or_insert((&follower.snapshot, 0));
            entry.1 += 1;
        }
        let retained: Vec<_> = snapshots
            .values()
            .filter(|(snapshot, count)| Arc::strong_count(snapshot) == *count)
            .map(|(snapshot, _)| Arc::clone(snapshot))
            .collect();
        let credit: usize = retained
            .iter()
            .map(|snapshot| snapshot.permit.num_permits())
            .sum();
        let permit = reserve(budget, maximum.saturating_sub(credit))?;
        Ok(Self {
            followers,
            permit,
            maximum,
            retained,
        })
    }
    fn replace(mut self, state: &mut TermState, budget: &Arc<Semaphore>) -> Result<()> {
        let empty = Arc::new(Snapshot {
            text: String::new(),
            permit: reserve(budget, 0)?,
        });
        for id in &self.followers {
            let Some(follower) = state.followers.get_mut(id) else {
                continue;
            };
            let previous = std::mem::replace(&mut follower.snapshot, empty.clone());
            if let Ok(previous) = Arc::try_unwrap(previous) {
                drop(previous.text);
                self.permit.merge(previous.permit);
            }
            // All fallible epoch admission was checked before native resize or mutation.
            follower.reset(empty.clone())?;
        }
        for previous in self.retained {
            if let Ok(previous) = Arc::try_unwrap(previous) {
                drop(previous.text);
                self.permit.merge(previous.permit);
            }
        }
        let excess = self.permit.num_permits() - self.maximum;
        drop(self.permit.split(excess));
        state.sync_parser();
        let snapshot = snapshot(&state.parser, self.maximum, self.permit)?;
        for id in self.followers {
            let Some(follower) = state.followers.get_mut(&id) else {
                continue;
            };
            follower.end = snapshot.text.len() as u64;
            follower.oldest = follower.end;
            follower.snapshot = snapshot.clone();
        }
        Ok(())
    }
}
impl Follower {
    pub(super) fn new(snapshot: Arc<Snapshot>, queue: OwnedSemaphorePermit, epoch: u64) -> Self {
        let end = snapshot.text.len() as u64;
        Self {
            last_read: std::time::Instant::now(),
            snapshot,
            stream_epoch: epoch,
            chunks: VecDeque::new(),
            oldest: end,
            end,
            bytes: 0,
            reading: Arc::new(Semaphore::new(1)),
            _queue: queue,
        }
    }
    fn reset(&mut self, snapshot: Arc<Snapshot>) -> Result<()> {
        self.stream_epoch = self.stream_epoch.checked_add(1).ok_or(PtyError::Capacity)?;
        self.end = snapshot.text.len() as u64;
        self.oldest = self.end;
        self.snapshot = snapshot;
        self.chunks.clear();
        self.bytes = 0;
        Ok(())
    }
    fn push(&mut self, text: Arc<str>) -> Result<()> {
        let start = self.end;
        self.end = self
            .end
            .checked_add(text.len() as u64)
            .ok_or(PtyError::Capacity)?;
        self.bytes += chunk_cost(text.len());
        self.chunks.push_back(Chunk { start, text });
        while self.bytes > MAXIMUM_FOLLOWER_BYTES {
            let chunk = self.chunks.pop_front().expect("nonempty retained output");
            self.bytes -= chunk_cost(chunk.text.len());
            self.oldest = chunk.start + chunk.text.len() as u64;
        }
        Ok(())
    }
    fn page(&self, cursor: u64) -> Result<String> {
        if cursor > self.end {
            return Err(PtyError::Invalid(
                "terminal output cursor exceeds the stream".into(),
            ));
        }
        if cursor < (self.snapshot.text.len() as u64) {
            return slice(
                &self.snapshot.text,
                usize::try_from(cursor).expect("cursor lies in an allocated snapshot"),
            );
        }
        if cursor < self.oldest {
            return Err(PtyError::Invalid("terminal output cursor expired".into()));
        }
        let start = self
            .chunks
            .partition_point(|chunk| chunk.start + chunk.text.len() as u64 <= cursor);
        let available = usize::try_from(self.end - cursor)
            .unwrap_or(MAXIMUM_OUTPUT_PAGE_BYTES)
            .min(MAXIMUM_OUTPUT_PAGE_BYTES);
        let mut page = String::with_capacity(available);
        for chunk in self.chunks.iter().skip(start) {
            let offset = usize::try_from(cursor.saturating_sub(chunk.start))
                .expect("cursor lies in an allocated chunk");
            if !chunk.text.is_char_boundary(offset) {
                return Err(PtyError::Invalid("terminal cursor splits UTF-8".into()));
            }
            let mut end = chunk
                .text
                .len()
                .min(offset + MAXIMUM_OUTPUT_PAGE_BYTES - page.len());
            while !chunk.text.is_char_boundary(end) {
                end -= 1;
            }
            page.push_str(&chunk.text[offset..end]);
            if end < chunk.text.len() || page.len() == MAXIMUM_OUTPUT_PAGE_BYTES {
                break;
            }
        }
        Ok(page)
    }
}
fn slice(text: &str, start: usize) -> Result<String> {
    if !text.is_char_boundary(start) {
        return Err(PtyError::Invalid("terminal cursor splits UTF-8".into()));
    }
    let mut end = text.len().min(start + MAXIMUM_OUTPUT_PAGE_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(text[start..end].to_owned())
}
impl Term {
    fn replace_snapshot(
        &self,
        state: &mut TermState,
        replacement: SnapshotReplacement,
    ) -> Result<()> {
        if let Err(error) = replacement.replace(state, &self.shared.snapshots) {
            // A violated parser bound must never expose a silently incomplete stream.
            state.status.phase = Phase::Failed;
            self.process.terminate();
            self.changed.notify_waiters();
            return Err(error);
        }
        Ok(())
    }
    pub(super) fn feed(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > rsi_process::MAXIMUM_PTY_IO_BYTES {
            return Err(PtyError::Invalid(
                "native PTY output exceeds its bound".into(),
            ));
        }
        let mut state = lock(&self.inner);
        let bytes = state.filter.feed(bytes);
        if bytes.is_empty() {
            return Ok(());
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| PtyError::Io("filtered terminal output is not UTF-8".into()))?;
        let text: Arc<str> = text.into();
        state.unparsed_bytes += text.len();
        state.unparsed.push_back(text.clone());
        while state.unparsed_bytes > MAXIMUM_FOLLOWER_BYTES {
            let Some(evicted) = state.unparsed.pop_front() else {
                state.unparsed_bytes = 0;
                break;
            };
            state.unparsed_bytes = state.unparsed_bytes.saturating_sub(evicted.len());
            state.parser.process(evicted.as_bytes());
        }
        if !state.followers.is_empty() {
            for follower in state.followers.values_mut() {
                follower.push(text.clone())?;
            }
        }
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }
    pub(super) fn attach(&self) -> Result<Attachment> {
        let mut reclaimed = false;
        loop {
            let mut state = lock(&self.inner);
            if state.resizing {
                return Err(PtyError::Capacity);
            }
            if state.followers.len() >= MAXIMUM_ATTACHMENTS {
                state.reclaim_followers(std::time::Instant::now());
                if state.followers.len() >= MAXIMUM_ATTACHMENTS {
                    return Err(PtyError::Capacity);
                }
            }
            state.sync_parser();
            let (queue, snapshot) = match self
                .shared
                .follower_resources(&state.parser, state.status.size)
            {
                Err(PtyError::Capacity) if !reclaimed => {
                    drop(state);
                    self.shared.reclaim_followers(std::time::Instant::now());
                    reclaimed = true;
                    continue;
                }
                result => result?,
            };
            let id = self.shared.id("view")?;
            state
                .followers
                .insert(id.clone(), Follower::new(snapshot, queue, 1));
            return Ok(Attachment {
                terminal: state.status.clone(),
                id,
                stream_epoch: 1,
            });
        }
    }
    fn page(&self, attachment: &str, epoch: u64, cursor: u64) -> Result<OutputPage> {
        let mut state = lock(&self.inner);
        let follower = state
            .followers
            .get_mut(attachment)
            .ok_or_else(unavailable)?;
        follower.last_read = std::time::Instant::now();
        let expired = epoch == follower.stream_epoch
            && cursor >= follower.snapshot.text.len() as u64
            && cursor < follower.oldest;
        if expired {
            let group = Arc::as_ptr(&follower.snapshot);
            if state.resizing {
                return Err(PtyError::Capacity);
            }
            let replacement = SnapshotReplacement::reserve(
                &state,
                &self.shared.snapshots,
                state.status.size,
                Some(group),
            )?;
            self.replace_snapshot(&mut state, replacement)?;
        }
        let follower = state.followers.get(attachment).expect("validated follower");
        let reset = epoch != follower.stream_epoch;
        let cursor = if reset { 0 } else { cursor };
        let text = follower.page(cursor)?;
        Ok(OutputPage {
            terminal: state.status.clone(),
            attachment: attachment.into(),
            stream_epoch: follower.stream_epoch,
            reset,
            cursor,
            next_cursor: cursor + text.len() as u64,
            text,
        })
    }
    fn available_window(&self, attachment: &str, epoch: u64, cursor: u64) -> Result<(usize, bool)> {
        let state = lock(&self.inner);
        let follower = state.followers.get(attachment).ok_or_else(unavailable)?;
        if epoch != follower.stream_epoch
            || !matches!(state.status.phase, Phase::Running)
            || (cursor >= follower.snapshot.text.len() as u64 && cursor < follower.oldest)
        {
            return Ok((MAXIMUM_OUTPUT_PAGE_BYTES, true));
        }
        if cursor > follower.end {
            return Err(PtyError::Invalid(
                "terminal output cursor exceeds the stream".into(),
            ));
        }
        let available = usize::try_from(follower.end - cursor)
            .unwrap_or(MAXIMUM_OUTPUT_PAGE_BYTES)
            .min(MAXIMUM_OUTPUT_PAGE_BYTES);
        Ok((available, false))
    }
    pub(super) async fn read(
        &self,
        attachment: &str,
        epoch: u64,
        cursor: u64,
        wait_for_output: bool,
    ) -> Result<OutputPage> {
        let reading = {
            let state = lock(&self.inner);
            state
                .followers
                .get(attachment)
                .ok_or_else(unavailable)?
                .reading
                .clone()
        };
        let _permit = reading
            .try_acquire_owned()
            .map_err(|_| PtyError::Capacity)?;
        loop {
            let changed = self.changed.notified();
            let (available, immediate) = self.available_window(attachment, epoch, cursor)?;
            if immediate || available >= MAXIMUM_OUTPUT_PAGE_BYTES {
                return self.page(attachment, epoch, cursor);
            }
            if available > 0 {
                // Allow at most two non-sleeping runtime turns so immediately-ready
                // pipe chunks land in the follower without incurring OS timer ticks.
                for _ in 0..2 {
                    tokio::task::yield_now().await;
                    let (now_avail, now_imm) =
                        self.available_window(attachment, epoch, cursor)?;
                    if now_imm || now_avail >= MAXIMUM_OUTPUT_PAGE_BYTES {
                        break;
                    }
                }
                return self.page(attachment, epoch, cursor);
            }
            if !wait_for_output {
                let _ = tokio::time::timeout(Duration::from_millis(200), changed).await;
                return self.page(attachment, epoch, cursor);
            }
            changed.await;
        }
    }
    pub(super) async fn resize(
        self: &Arc<Self>,
        attachment: &str,
        epoch: u64,
        size: Size,
        lease: Option<&rsi_execution::ExecutionLease>,
    ) -> Result<Terminal> {
        size.validate()?;
        let process = self.process.view(lease).map_err(native)?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| unavailable())?;
        let (screen_size, screen, replacement) = {
            let mut state = lock(&self.inner);
            Self::controller(&state, attachment, epoch)?;
            if state.inflight || state.resizing {
                return Err(PtyError::Capacity);
            }
            let screen_size = Size {
                rows: state.screen_size.rows.max(size.rows),
                columns: state.screen_size.columns.max(size.columns),
            };
            let screen = reserve(
                &self.shared.screens,
                screen_bytes(screen_size)? - state.screen.num_permits(),
            )?;
            // Retain the credited snapshots until ACK, even if followers detach.
            let replacement =
                SnapshotReplacement::reserve(&state, &self.shared.snapshots, size, None)?;
            state.resizing = true;
            (screen_size, screen, replacement)
        };
        let guard = ResizeGuard(self.clone());
        let term = self.clone();
        runtime
            .spawn(async move {
                process.resize(size.native()).await.map_err(native)?;
                let mut state = lock(&term.inner);
                state.sync_parser();
                state.parser.screen_mut().set_size(size.rows, size.columns);
                state.status.size = size;
                state.screen.merge(screen);
                state.screen_size = screen_size;
                term.replace_snapshot(&mut state, replacement)?;
                let status = state.status.clone();
                drop(state);
                drop(guard);
                Ok(status)
            })
            .await
            .map_err(|_| PtyError::OutcomeUnknown)?
    }
}

fn chunk_cost(bytes: usize) -> usize {
    bytes + 2 * std::mem::size_of::<Chunk>() + 2 * std::mem::size_of::<usize>()
}

struct ResizeGuard(Arc<Term>);
impl Drop for ResizeGuard {
    fn drop(&mut self) {
        lock(&self.0.inner).resizing = false;
        self.0.changed.notify_waiters();
    }
}
