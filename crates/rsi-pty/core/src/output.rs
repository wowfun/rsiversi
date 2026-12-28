//! Bounded snapshot and follower streams, independent of transcript retention.
use super::{
    Arc, Attachment, Chunk, Duration, Follower, MAXIMUM_ATTACHMENTS, MAXIMUM_FOLLOWER_BYTES,
    MAXIMUM_OUTPUT_PAGE_BYTES, OutputPage, OwnedSemaphorePermit, Phase, PtyError, Result, Size,
    Snapshot, Term, TermState, Terminal, VecDeque, lock, native, reserve, screen_bytes,
    snapshot_bytes, snapshot_text, unavailable,
};
impl Follower {
    pub(super) fn new(snapshot: Snapshot, queue: OwnedSemaphorePermit, epoch: u64) -> Self {
        let end = snapshot.text.len() as u64;
        Self {
            appearance_pending: false,
            last_read: std::time::Instant::now(),
            delivered_size: snapshot.size,
            snapshot,
            stream_epoch: epoch,
            chunks: VecDeque::new(),
            oldest: end,
            end,
            bytes: 0,
            reader: Arc::new(()),
            _queue: queue,
        }
    }
    pub(super) fn reading(&self) -> bool {
        // Only read() clones this token, under the terminal lock. Drop may race.
        Arc::strong_count(&self.reader) > 1
    }
    fn push(&mut self, text: Arc<str>, size: Size) -> Result<()> {
        let start = self.end;
        self.end = self
            .end
            .checked_add(text.len() as u64)
            .ok_or(PtyError::Capacity)?;
        self.bytes += chunk_cost(text.len());
        self.chunks.push_back(Chunk { start, size, text });
        while self.bytes > MAXIMUM_FOLLOWER_BYTES {
            let chunk = self.chunks.pop_front().expect("nonempty retained output");
            self.bytes -= chunk_cost(chunk.text.len());
            self.oldest = chunk.start + chunk.text.len() as u64;
        }
        Ok(())
    }
    fn page(&self, cursor: u64, available: usize, terminal: &mut Terminal) -> Result<String> {
        if available == 0 {
            return Ok(String::new());
        }
        if cursor < (self.snapshot.text.len() as u64) {
            terminal.size = self.snapshot.size;
            return slice(
                &self.snapshot.text,
                usize::try_from(cursor).expect("cursor lies in an allocated snapshot"),
            );
        }
        let start = self
            .chunks
            .partition_point(|chunk| chunk.start + chunk.text.len() as u64 <= cursor);
        terminal.size = self.chunks[start].size;
        let mut page = String::with_capacity(available);
        for chunk in self.chunks.iter().skip(start) {
            if chunk.size != terminal.size {
                break;
            }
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
impl TermState {
    pub(super) fn push_output(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let text: Arc<str> = text.into();
        let size = self.status.size;
        for follower in self.followers.values_mut() {
            follower.push(text.clone(), size)?;
        }
        self.unparsed_bytes += chunk_cost(text.len());
        self.unparsed.push_back(text);
        if self.unparsed_bytes > MAXIMUM_FOLLOWER_BYTES {
            self.fit_parser();
            while self.unparsed_bytes > MAXIMUM_FOLLOWER_BYTES {
                let evicted = self.unparsed.pop_front().expect("nonempty unparsed output");
                self.unparsed_bytes -= chunk_cost(evicted.len());
                self.parser.process(evicted.as_bytes());
            }
        }
        Ok(())
    }
}
impl Term {
    fn refresh_snapshot(&self, state: &mut TermState, attachment: &str) -> Result<()> {
        if state.resizing {
            return Err(PtyError::Capacity);
        }
        let size = state.status.size;
        let maximum = snapshot_bytes(size);
        let follower = state
            .followers
            .get_mut(attachment)
            .expect("attached reader");
        let epoch = follower
            .stream_epoch
            .checked_add(1)
            .ok_or(PtyError::Capacity)?;
        let snapshot = &mut follower.snapshot;
        let held = snapshot.permit.num_permits();
        if maximum > held {
            snapshot
                .permit
                .merge(reserve(&self.shared.snapshots, maximum - held)?);
        }
        // Admission is complete. Release old text before serializing its replacement.
        snapshot.text = String::new();
        if maximum < held {
            drop(snapshot.permit.split(held - maximum));
        }
        state.sync_parser();
        let text = snapshot_text(&state.parser, maximum).inspect_err(|_| {
            // A violated parser bound must never expose a silently incomplete stream.
            state.status.phase = Phase::Failed;
            self.process.terminate();
            self.changed.notify_waiters();
        })?;
        let follower = state
            .followers
            .get_mut(attachment)
            .expect("attached reader");
        follower.stream_epoch = epoch;
        follower.end = text.len() as u64;
        follower.oldest = follower.end;
        follower.snapshot.size = size;
        follower.snapshot.text = text;
        follower.chunks.clear();
        follower.bytes = 0;
        Ok(())
    }
    pub(super) fn feed(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > rsi_process::MAXIMUM_PTY_IO_BYTES {
            return Err(PtyError::Invalid(
                "native PTY output exceeds its bound".into(),
            ));
        }
        let mut state = lock(&self.inner);
        let text = state.filter.feed(bytes);
        if state.filter.changed {
            for follower in state.followers.values_mut() {
                follower.appearance_pending = true;
            }
        }
        if text.is_empty() && !state.filter.changed {
            return Ok(());
        }
        state.push_output(&text)?;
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
    pub(super) async fn read(
        &self,
        attachment: &str,
        epoch: u64,
        cursor: u64,
        wait_for_output: bool,
    ) -> Result<OutputPage> {
        self.read_page(attachment, epoch, cursor, wait_for_output, false)
            .await
    }
    pub(super) async fn read_page(
        &self,
        attachment: &str,
        epoch: u64,
        cursor: u64,
        wait_for_output: bool,
        first: bool,
    ) -> Result<OutputPage> {
        let mut reader = None;
        let mut yields = 2;
        let mut bulk_deadline = None;
        loop {
            let changed = self.changed.notified();
            let partial = {
                let mut guard = lock(&self.inner);
                let state = &mut *guard;
                let mut follower = state
                    .followers
                    .get_mut(attachment)
                    .ok_or_else(unavailable)?;
                // A reader only needs to reserve its place across an await.
                if reader.is_none() && follower.reading() {
                    return Err(PtyError::Capacity);
                }
                if epoch == follower.stream_epoch
                    && cursor >= follower.snapshot.text.len() as u64
                    && cursor < follower.oldest
                {
                    self.refresh_snapshot(state, attachment)?;
                    follower = state
                        .followers
                        .get_mut(attachment)
                        .expect("refreshed follower");
                }
                let reset = epoch != follower.stream_epoch;
                let cursor = if reset { 0 } else { cursor };
                let available = follower
                    .end
                    .checked_sub(cursor)
                    .ok_or_else(|| {
                        PtyError::Invalid("terminal output cursor exceeds the stream".into())
                    })?
                    .min(MAXIMUM_OUTPUT_PAGE_BYTES as u64);
                let appearance =
                    follower.appearance_pending || (first && state.filter.appearance.is_some());
                if reset
                    || appearance
                    || follower.delivered_size != state.status.size
                    || (first && cursor != 0)
                    || available == MAXIMUM_OUTPUT_PAGE_BYTES as u64
                    || yields == 0
                    || bulk_deadline.is_some_and(|end| tokio::time::Instant::now() >= end)
                    || !matches!(state.status.phase, Phase::Running)
                {
                    let mut terminal = state.status.clone();
                    let text = follower.page(
                        cursor,
                        usize::try_from(available).expect("bounded page"),
                        &mut terminal,
                    )?;
                    follower.delivered_size = terminal.size;
                    follower.last_read = std::time::Instant::now();
                    follower.appearance_pending = false;
                    return Ok(OutputPage {
                        appearance: if reset || appearance || cursor == 0 {
                            state.filter.appearance.clone()
                        } else {
                            None
                        },
                        terminal,
                        attachment: attachment.into(),
                        stream_epoch: follower.stream_epoch,
                        reset,
                        cursor,
                        next_cursor: cursor + text.len() as u64,
                        text,
                    });
                }
                reader.get_or_insert_with(|| follower.reader.clone());
                available
            };
            if wait_for_output && partial >= 2048 {
                // Follow the producer during a burst. New chunks never extend the deadline.
                let deadline = *bulk_deadline
                    .get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_millis(1));
                if tokio::time::timeout_at(deadline, changed).await.is_err() {
                    yields = 0;
                }
            } else if partial > 0 {
                // Let ready pipe chunks coalesce without paying for OS timer ticks.
                yields -= 1;
                tokio::task::yield_now().await;
            } else if wait_for_output {
                changed.await;
            } else {
                let _ = tokio::time::timeout(Duration::from_millis(200), changed).await;
                yields = 0;
            }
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
        let (screen_size, screen) = {
            let mut state = lock(&self.inner);
            Self::controller(&state, attachment, epoch)?;
            if state.input_pending() || state.resizing {
                return Err(PtyError::Capacity);
            }
            if size == state.status.size {
                return Ok(state.status.clone());
            }
            let screen_size = Size {
                rows: state.screen_size.rows.max(size.rows),
                columns: state.screen_size.columns.max(size.columns),
            };
            let screen = (screen_size != state.screen_size)
                .then(|| {
                    reserve(
                        &self.shared.screens,
                        screen_bytes(screen_size) - state.screen.num_permits(),
                    )
                })
                .transpose()?;
            state.resizing = true;
            (screen_size, screen)
        };
        let guard = ResizeGuard(self.clone());
        let term = self.clone();
        runtime
            .spawn(async move {
                process.resize(size.native()).await.map_err(native)?;
                let mut state = lock(&term.inner);
                if !state.unparsed.is_empty() {
                    state.sync_parser();
                }
                state.status.size = size;
                if let Some(screen) = screen {
                    state.screen.merge(screen);
                    state.screen_size = screen_size;
                }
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
