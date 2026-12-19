//! One timer per waiting Tool. Only the broker lock arbitrates holds,
//! answers and expiry. The wall clock is for display on other devices.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

const FOREGROUND: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub(super) struct Deadline {
    until: Instant,
    display: Option<u64>,
}

impl Deadline {
    pub fn new() -> Self {
        let until = Instant::now() + FOREGROUND;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            until,
            display: Some(
                u64::try_from((now + FOREGROUND).as_millis()).expect("Unix milliseconds fit"),
            ),
        }
    }

    pub fn snapshot<T>(self, request: T) -> rsi_user_questions_protocol::Waiting<T> {
        rsi_user_questions_protocol::Waiting {
            request,
            deadline_ms: self.display,
        }
    }

    pub fn expired(self) -> bool {
        self.display.is_some() && Instant::now() >= self.until
    }

    pub fn hold(&mut self, changed: impl FnOnce()) -> bool {
        if self.expired() {
            return false;
        }
        if self.display.take().is_some() {
            changed();
        }
        true
    }

    pub async fn wait<T>(
        self,
        reply: &mut oneshot::Receiver<T>,
        still_timed: impl FnOnce() -> bool,
    ) -> Result<Option<T>, oneshot::error::RecvError> {
        match timeout_at(self.until, &mut *reply).await {
            Ok(result) => result.map(Some),
            // A delivered answer can outlive its receipt and a new registration
            // with the same key. Check our receiver after taking the registry lock.
            Err(_) if still_timed() && reply.is_empty() => Ok(None),
            Err(_) => reply.await.map(Some),
        }
    }
}
