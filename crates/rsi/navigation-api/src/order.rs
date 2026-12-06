use super::{
    ApiError, Deserialize, HostEpoch, NavigationClient, NavigationEntry, NavigationFilter,
    NavigationOperation, Never, Result, Serialize, SessionId, call_json, revision,
};
use rsi_agent_session_protocol::ExecutionCoordinates;
use rsi_agent_store_protocol::MAXIMUM_ORDER_MEMBERS;

const MAXIMUM_ORDER_SEED_BYTES: usize = 128 * 1024;

/// Complete ordering scope independent of search, archive and pin filtering.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OrderScope {
    /// Flat membership across all execution coordinates.
    All,
    /// One exact machine and canonical workspace path.
    Coordinates {
        /// Immutable coordinates, never execution authority.
        coordinates: ExecutionCoordinates,
    },
}
impl OrderScope {
    /// Optional exact Store index scope.
    pub fn coordinates(&self) -> Option<&ExecutionCoordinates> {
        match self {
            Self::All => None,
            Self::Coordinates { coordinates } => Some(coordinates),
        }
    }
}
/// Partition metadata accompanying one complete member identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderMember {
    /// The first Turn has yet to start, including inherited history.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blank: bool,
    /// Zero-based shared Workspace account position within the visible group.
    pub account_position: u16,
    /// Lossless initial activity rank, independent of later live changes.
    pub last_activity_ms: String,
    /// Index of the exact execution coordinate group.
    pub group: u16,
    /// Exact durable identity.
    pub session: SessionId,
    /// Shared pin partition; moves cannot cross it.
    pub pinned: bool,
    /// Revision at which a Session entered its current pin or archive partition, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_revision: Option<String>,
    /// Shared archive partition.
    pub archived: bool,
}
/// Complete coordinate group and its current optional registration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderGroup {
    /// Machine and canonical directory, independent of registration lifetime.
    pub coordinates: ExecutionCoordinates,
    /// Current registration of these members, absent for unattached Sessions.
    pub workspace: Option<rsi_workspace_protocol::WorkspaceId>,
}
/// Complete membership, or explicit capacity refusal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OrderMembership {
    /// Every identity in the scope, strictly ascending.
    Available {
        /// Distinct coordinate and registration pairs in first-member order.
        groups: Vec<OrderGroup>,
        /// Reconcile all members before reading summary pages.
        members: Vec<OrderMember>,
    },
    /// Preserve saved order and continue with updated ordering.
    TooLarge,
}
/// Exact complete seed for device-local manual ordering.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderSeed {
    /// Scope selected by the caller.
    pub scope: OrderScope,
    /// Host generation that produced this seed.
    pub host_epoch: HostEpoch,
    /// Shared partition metadata revision.
    pub metadata_revision: String,
    /// Complete bounded membership or explicit refusal.
    pub membership: OrderMembership,
}
impl OrderSeed {
    /// Checks remote identities, partitions and complete encoded size.
    pub fn validate(&self) -> Result<()> {
        self.validate_membership()?;
        if self.exceeds_bytes()? {
            return Err(ApiError::Invalid("order seed exceeds 128 KiB".into()));
        }
        Ok(())
    }
    /// Produces a complete server seed or an explicit byte-budget refusal.
    /// Malformed membership remains an error, never a capacity result.
    pub fn bounded(mut self) -> Result<Self> {
        self.validate_membership()?;
        if self.exceeds_bytes()? {
            self.membership = OrderMembership::TooLarge;
        }
        Ok(self)
    }
    fn validate_membership(&self) -> Result<()> {
        let revision_bound = revision(&self.metadata_revision)?;
        if let OrderMembership::Available { members, .. } = &self.membership {
            let mut positions =
                std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
            for member in members {
                if !positions
                    .entry(member.group)
                    .or_default()
                    .insert(member.account_position)
                {
                    return Err(ApiError::Invalid(
                        "duplicate Workspace account position".into(),
                    ));
                }
                if let Some(rank) = &member.partition_revision
                    && (!(member.pinned || member.archived)
                        || !(1..=revision_bound).contains(&revision(rank)?))
                {
                    return Err(ApiError::Invalid(
                        "invalid order member partition revision".into(),
                    ));
                }
                if revision(&member.last_activity_ms)? == 0 {
                    return Err(ApiError::Invalid("invalid order member activity".into()));
                }
            }
            if positions.values().any(|group| {
                group
                    .iter()
                    .copied()
                    .ne(0..u16::try_from(group.len()).unwrap_or(u16::MAX))
            }) {
                return Err(ApiError::Invalid(
                    "non-contiguous Workspace account positions".into(),
                ));
            }
        }
        if let OrderMembership::Available { members, groups } = &self.membership
            && (members.len() > MAXIMUM_ORDER_MEMBERS
                || !valid_groups(groups, members, self.scope.coordinates())
                || members
                    .windows(2)
                    .any(|pair| pair[0].session >= pair[1].session)
                || members
                    .iter()
                    .any(|member| member.archived && member.pinned))
        {
            return Err(ApiError::Invalid(
                "invalid complete order membership".into(),
            ));
        }
        Ok(())
    }
    fn exceeds_bytes(&self) -> Result<bool> {
        Ok(serde_json::to_vec(self)
            .map_err(|_| ApiError::Invalid("invalid order seed".into()))?
            .len()
            > MAXIMUM_ORDER_SEED_BYTES)
    }
}
/// Exact ordered summary batch, optionally bound to a manual-order seed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryRequest {
    /// Up to 64 distinct identities in device order.
    pub sessions: Vec<SessionId>,
    /// Revision of the manual-order seed, if presenting its members.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata_revision: Option<String>,
}
impl SummaryRequest {
    /// Validates external bounds before Store access.
    pub fn validate(&self) -> Result<()> {
        if let Some(expected) = &self.metadata_revision {
            revision(expected)?;
        }
        rsi_agent_store_protocol::validate_activity_summaries(&self.sessions)
            .map_err(|_| ApiError::Invalid("summary request exceeds 64 unique identities".into()))
    }
}
/// Ordered summaries; absent identities retain their requested positions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryPage {
    /// Exact shared metadata revision.
    pub metadata_revision: String,
    /// Exactly one optional row per requested identity.
    pub entries: Vec<Option<NavigationEntry>>,
}

impl NavigationClient {
    /// Reads complete membership before reconciling device order.
    pub async fn order_seed(&self, scope: OrderScope) -> Result<OrderSeed> {
        let value = match call_json::<_, OrderSeed, Never>(
            self.api.as_ref(),
            &NavigationOperation::OrderSeed.spec(),
            &scope,
        )
        .await?
        {
            Ok(value) => value,
            Err(never) => match never {},
        };
        value.validate()?;
        if value.scope != scope || value.host_epoch != self.api.description().host_epoch {
            return Err(ApiError::Invalid("order seed scope or Host changed".into()));
        }
        Ok(value)
    }
    /// Reads a device-ordered batch without history or Session attachment.
    pub async fn summaries(&self, request: SummaryRequest) -> Result<SummaryPage> {
        request.validate()?;
        let page = match call_json::<_, SummaryPage, Never>(
            self.api.as_ref(),
            &NavigationOperation::Summaries.spec(),
            &request,
        )
        .await?
        {
            Ok(value) => value,
            Err(never) => match never {},
        };
        let revision_matches = match &request.metadata_revision {
            Some(expected) => expected == &page.metadata_revision,
            None => revision(&page.metadata_revision).is_ok(),
        };
        if !revision_matches || page.entries.len() != request.sessions.len() {
            return Err(ApiError::Invalid(
                "summary identity or revision changed".into(),
            ));
        }
        let all_sessions = NavigationFilter {
            archived: None,
            ..Default::default()
        };
        for (id, value) in request.sessions.iter().zip(&page.entries) {
            if let Some(value) = value {
                super::validation::entry(value, &all_sessions, "")?;
                if &value.session != id {
                    return Err(ApiError::Invalid("summary identity changed".into()));
                }
            }
        }
        Ok(page)
    }
}

fn valid_groups(
    groups: &[OrderGroup],
    members: &[OrderMember],
    scope: Option<&ExecutionCoordinates>,
) -> bool {
    let mut registrations = std::collections::BTreeSet::new();
    if groups
        .iter()
        .filter_map(|group| group.workspace.as_ref())
        .any(|id| !registrations.insert(id))
        || groups.len() > members.len()
        || groups
            .iter()
            .map(|group| (&group.coordinates, group.workspace.as_ref()))
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != groups.len()
    {
        return false;
    }
    let mut used = std::collections::BTreeSet::new();
    for member in members {
        let index = usize::from(member.group);
        let Some(coordinates) = groups.get(index) else {
            return false;
        };
        if scope.is_some_and(|scope| &coordinates.coordinates != scope)
            || !used.contains(&index) && index != used.len()
        {
            return false;
        }
        used.insert(index);
    }
    used.len() == groups.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn seed() -> OrderSeed {
        OrderSeed {
            scope: OrderScope::All,
            host_epoch: HostEpoch::from_bytes([1; 16]),
            metadata_revision: "1".into(),
            membership: OrderMembership::Available {
                groups: vec![OrderGroup {
                    coordinates: ExecutionCoordinates::new(
                        rsi_agent_session_protocol::ExecutionLocation::Local,
                        "/workspace",
                    )
                    .unwrap(),
                    workspace: None,
                }],
                members: vec![OrderMember {
                    blank: false,
                    account_position: 0,
                    last_activity_ms: "1".into(),
                    group: 0,
                    session: SessionId::new("one").unwrap(),
                    partition_revision: None,
                    pinned: false,
                    archived: false,
                }],
            },
        }
    }
    #[test]
    fn malformed_seed_remains_an_error_instead_of_capacity() {
        let mut seed = seed();
        if let OrderMembership::Available { members, .. } = &mut seed.membership {
            members[0].group = 1;
        }
        assert!(matches!(seed.bounded(), Err(ApiError::Invalid(_))));
    }
    #[test]
    fn distinct_groups_cannot_claim_the_same_registration() {
        let mut value = seed();
        if let OrderMembership::Available { members, groups } = &mut value.membership {
            let id = rsi_workspace_protocol::WorkspaceId::parse("a".repeat(64)).unwrap();
            groups[0].workspace = Some(id.clone());
            groups.push(OrderGroup {
                coordinates: ExecutionCoordinates::new(
                    rsi_agent_session_protocol::ExecutionLocation::Local,
                    "/other",
                )
                .unwrap(),
                workspace: Some(id),
            });
            let mut second = members[0].clone();
            second.session = SessionId::new("two").unwrap();
            second.group = 1;
            members.push(second);
        }
        assert!(value.validate().is_err());
    }
    #[test]
    fn remote_account_positions_must_be_complete_and_unique_per_group() {
        let mut value = seed();
        if let OrderMembership::Available { members, .. } = &mut value.membership {
            members[0].account_position = 1;
        }
        assert!(value.validate().is_err());
        let mut value = seed();
        if let OrderMembership::Available { members, .. } = &mut value.membership {
            let mut other = members[0].clone();
            other.session = SessionId::new("two").unwrap();
            members.push(other);
        }
        assert!(value.validate().is_err());
    }
    #[test]
    fn valid_membership_with_an_oversized_wire_envelope_is_explicitly_too_large() {
        let mut seed = seed();
        if let OrderMembership::Available { members, .. } = &mut seed.membership {
            *members = (0..1024)
                .map(|i| OrderMember {
                    blank: false,
                    account_position: i,
                    last_activity_ms: "1".into(),
                    group: 0,
                    session: SessionId::new(format!("{i:04}{}", "x".repeat(200))).unwrap(),
                    partition_revision: None,
                    pinned: false,
                    archived: false,
                })
                .collect();
        }
        assert!(matches!(
            seed.bounded().unwrap().membership,
            OrderMembership::TooLarge
        ));
    }
}
