//! Bounded independent launch tickets for one resident browser device.
use rsi_api_protocol::{ApiError, Result};
use rsi_credentials_protocol::SecretValue;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

const MAX_TICKETS: usize = 64;
type PendingTicket = (rsi_meta::Deadline, Arc<SecretValue>);

pub(super) struct Tickets {
    execution: rsi_meta::Execution,
    pending: Mutex<BTreeMap<[u8; 32], PendingTicket>>,
}
impl std::fmt::Debug for Tickets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserLaunchTickets")
            .finish_non_exhaustive()
    }
}
impl Tickets {
    pub fn new(execution: rsi_meta::Execution) -> Self {
        Self {
            execution,
            pending: Mutex::new(BTreeMap::new()),
        }
    }
    pub fn mint(&self, credential: Arc<SecretValue>) -> Result<SecretValue> {
        let mut entropy = [0; 32];
        getrandom::fill(&mut entropy)
            .map_err(|_| ApiError::Backend("launch entropy unavailable".into()))?;
        let ticket = SecretValue::new(hex::encode(entropy))
            .map_err(|_| ApiError::Backend("launch ticket unavailable".into()))?;
        rsi_counters::observe!(Hashing);
        let digest = Sha256::digest(ticket.expose_secret().as_bytes()).into();
        rsi_counters::observe!(Locking);
        let mut pending = self.pending.lock().expect("launch tickets");
        if pending.len() == MAX_TICKETS {
            pending.retain(|_, (expiry, _)| !expiry.has_elapsed());
            if pending.len() == MAX_TICKETS {
                return Err(ApiError::Invalid(
                    "outstanding browser launch ticket capacity reached".into(),
                ));
            }
        }
        let expiry = self.execution.deadline_after(Duration::from_mins(10));
        pending.insert(digest, (expiry, credential));
        Ok(ticket)
    }
    pub fn clear(&self) {
        rsi_counters::observe!(Locking);
        self.pending.lock().expect("launch tickets").clear();
    }
}
impl rsi_api_http::BrowserBootstrap for Tickets {
    fn redeem(&self, ticket: &str) -> Result<Arc<SecretValue>> {
        rsi_counters::observe!(Hashing);
        let digest: [u8; 32] = Sha256::digest(ticket.as_bytes()).into();
        rsi_counters::observe!(Locking);
        let entry = self.pending.lock().expect("launch tickets").remove(&digest);
        entry
            .filter(|(expiry, _)| !expiry.has_elapsed())
            .map(|(_, credential)| credential)
            .ok_or(ApiError::Unauthorized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_api_http::BrowserBootstrap as _;

    fn listener() -> Tickets {
        Tickets::new(rsi_meta::Execution::native(
            tokio::runtime::Handle::current(),
        ))
    }

    #[tokio::test(start_paused = true)]
    async fn tickets_share_one_credential_and_are_bound_to_their_listener() {
        let tickets = listener();
        let credential = Arc::new(SecretValue::new("same-browser-device").unwrap());
        let first = tickets.mint(credential.clone()).unwrap();
        let second = tickets.mint(credential.clone()).unwrap();
        assert_ne!(first.expose_secret(), second.expose_secret());
        assert!(listener().redeem(first.expose_secret()).is_err());
        for ticket in [first, second] {
            let issued = tickets.redeem(ticket.expose_secret()).unwrap();
            assert!(Arc::ptr_eq(&issued, &credential));
            assert!(tickets.redeem(ticket.expose_secret()).is_err());
        }
        let retired = tickets.mint(credential).unwrap();
        tickets.clear();
        assert!(tickets.redeem(retired.expose_secret()).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn capacity_reclaims_expired_entries_and_preserves_younger_tickets() {
        let tickets = listener();
        let credential = Arc::new(SecretValue::new("same-browser-device").unwrap());
        for _ in 0..MAX_TICKETS - 1 {
            tickets.mint(credential.clone()).unwrap();
        }
        tokio::time::advance(Duration::from_mins(1)).await;
        let younger = tickets.mint(credential.clone()).unwrap();
        assert!(tickets.mint(credential.clone()).is_err());
        tokio::time::advance(Duration::from_mins(9)).await;
        let fresh = tickets.mint(credential.clone()).unwrap();
        assert!(Arc::ptr_eq(
            &tickets.redeem(younger.expose_secret()).unwrap(),
            &credential
        ));
        tokio::time::advance(Duration::from_mins(10)).await;
        assert!(matches!(
            tickets.redeem(fresh.expose_secret()),
            Err(ApiError::Unauthorized)
        ));
        assert_eq!(Arc::strong_count(&credential), 1);
    }

    #[tokio::test]
    async fn simultaneous_redemptions_have_exactly_one_winner() {
        let tickets = listener();
        let secret = tickets
            .mint(Arc::new(SecretValue::new("browser-device").unwrap()))
            .unwrap();
        let ready = std::sync::Barrier::new(8);
        let winners = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        ready.wait();
                        tickets.redeem(secret.expose_secret()).is_ok()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| usize::from(handle.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(winners, 1);
    }
}
