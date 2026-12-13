use super::{
    ApiError, Catalog, CatalogRequest, ChangeKind, ChangeResult, Commit, Failure, Grant,
    GrantScope, Grants, HostEpoch, Outcome, Preview, Result, SetGrant, Target,
};
fn invalid() -> ApiError {
    ApiError::Invalid("Invalid Profile leaf metadata".into())
}
pub(super) fn hex(value: &str, size: usize) -> Result<()> {
    if value.len() != size
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid());
    }
    Ok(())
}
/// Validates the shared bounded leaf instance identity.
pub fn validate_leaf(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    Ok(())
}
fn profile(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 255
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || value == "standard"
    {
        return Err(invalid());
    }
    Ok(())
}
impl Target {
    /// Validates the exact root and closed writable Host source selection.
    pub fn validate(&self) -> Result<()> {
        hex(&self.root, 64)?;
        profile(&self.profile)?;
        validate_leaf(&self.leaf)
    }
}
impl Grant {
    /// Validates a scope before persistence or presentation.
    pub fn validate(&self) -> Result<()> {
        if matches!(self.principal, super::Principal::Agent(_)) {
            return Err(invalid());
        }
        self.scope.validate()
    }
}
impl GrantScope {
    /// Bounds each authority variant before persistence, lookup or presentation.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Profile { target, .. } => target.validate(),
            Self::SshUse { .. } | Self::SshManage { .. } => Ok(()),
            Self::SshStdio {
                server,
                credentials,
                ..
            } => {
                rsi_mcp_protocol::validate_server_id(server).map_err(|_| invalid())?;
                if credentials.len() > 32 || credentials.windows(2).any(|pair| pair[0] >= pair[1]) {
                    return Err(invalid());
                }
                for reference in credentials {
                    if reference.owner().as_str() != rsi_mcp_protocol::CREDENTIAL_OWNER {
                        return Err(invalid());
                    }
                }
                Ok(())
            }
        }
    }
}
impl SetGrant {
    /// Bounds a grant CAS and returns its expected revision.
    pub fn validate(&self) -> Result<u64> {
        let expected = crate::revision(&self.expected)?;
        self.scope.validate()?;
        Ok(expected)
    }
}
impl Commit {
    /// Checks the Host and bounded reviewed change before source access.
    pub fn validate(&self, epoch: &HostEpoch) -> Result<()> {
        if &self.host_epoch != epoch {
            return Err(ApiError::Unavailable);
        }
        self.target.validate()?;
        self.change.validate()?;
        hex(&self.digest, 64)
    }
}
impl Grants {
    /// Maximum distinct authority scopes in one document.
    pub const MAXIMUM_SCOPES: usize = 256;

    /// Checks the wire or stored document and returns its canonical revision.
    pub fn validate(&self) -> Result<u64> {
        let revision = crate::revision(&self.revision)?;
        if self.scopes.len() > Self::MAXIMUM_SCOPES || self.scopes.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(invalid());
        }
        self.scopes.iter().try_for_each(Grant::validate)?;
        rsi_api_protocol::measure_json(self, super::MAXIMUM_REPLY_BYTES).map_err(|_| invalid())?;
        Ok(revision)
    }
}
impl Failure {
    /// Validates bounded redacted diagnostic metadata.
    pub fn validate(&self) -> Result<()> {
        if let Self::DisabledAncestor(id) = self {
            validate_leaf(id)?;
        }
        Ok(())
    }
}
impl Preview {
    /// Validates one exact Host-bound prepared proposal.
    pub fn validate(&self, epoch: &HostEpoch) -> Result<()> {
        if &self.host_epoch != epoch || (self.effective_enabled && !self.enabled) {
            return Err(invalid());
        }
        hex(&self.digest, 64)?;
        hex(&self.previous_version, 64)?;
        hex(&self.source_digest, 64)?;
        validate_leaf(&self.plugin)?;
        self.target.validate()?;
        if matches!(
            (self.operation, self.enabled),
            (ChangeKind::Enable, false) | (ChangeKind::Disable, true)
        ) {
            return Err(invalid());
        }
        Ok(())
    }
}
impl ChangeResult {
    /// Validates identity and separate source/runtime outcome.
    pub fn validate(&self, epoch: &HostEpoch) -> Result<()> {
        self.preview.validate(epoch)?;
        match &self.outcome {
            Outcome::Failed { failure } => failure.validate(),
            Outcome::Saved {
                version: Some(version),
                ..
            } => hex(version, 64),
            Outcome::Saved { version: None, .. } | Outcome::Pending | Outcome::Unknown => Ok(()),
        }
    }
}
impl CatalogRequest {
    /// Bounds the selected source and lexical cursor before filesystem work.
    pub fn validate(&self) -> Result<()> {
        if let Some(id) = &self.profile {
            profile(id)?;
        }
        if let Some(after) = &self.after {
            if self.profile.is_some() {
                validate_leaf(after)?;
            } else {
                profile(after)?;
            }
        }
        Ok(())
    }
}
impl Catalog {
    /// Maximum entries in a page of profiles or plugin leaves.
    pub const LIMIT: usize = 64;

    /// Validates response progress and excludes mixed-profile or secret fields.
    pub fn validate(&self, request: &CatalogRequest, epoch: &HostEpoch) -> Result<()> {
        request.validate()?;
        if &self.host_epoch != epoch
            || self.profiles.len() > Self::LIMIT
            || self.leaves.len() > Self::LIMIT
        {
            return Err(invalid());
        }
        if let Some(root) = &self.root {
            hex(root, 64)?;
            if let Some(id) = &self.selected {
                profile(id)?;
            }
        } else if self.selected.is_some()
            || !self.profiles.is_empty()
            || !self.leaves.is_empty()
            || self.next.is_some()
        {
            return Err(invalid());
        }
        if let Some(selected) = &request.profile {
            if !self.profiles.is_empty() {
                return Err(invalid());
            }
            for leaf in &self.leaves {
                validate_leaf(&leaf.target.leaf)?;
                validate_leaf(&leaf.plugin)?;
                if &leaf.target.profile != selected
                    || Some(&leaf.target.root) != self.root.as_ref()
                    || leaf.allowed.len() > 3
                    || leaf.allowed.windows(2).any(|p| p[0] >= p[1])
                    || (leaf.effective_enabled && !leaf.enabled)
                {
                    return Err(invalid());
                }
            }
        } else {
            if !self.leaves.is_empty() {
                return Err(invalid());
            }
            for id in &self.profiles {
                profile(id)?;
            }
        }
        let mut last = None;
        for id in self
            .profiles
            .iter()
            .chain(self.leaves.iter().map(|leaf| &leaf.target.leaf))
        {
            if last
                .or(request.after.as_ref())
                .is_some_and(|previous| id <= previous)
            {
                return Err(invalid());
            }
            last = Some(id);
        }
        if self.next.is_some() && self.next.as_ref() != last {
            return Err(invalid());
        }
        Ok(())
    }
}
