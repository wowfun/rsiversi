//! Content identity of validated evaluated programs; no executable recipe format.
use super::*;

struct DigestWriter<'a>(&'a mut Sha256);
impl std::io::Write for DigestWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn field(digest: &mut Sha256, value: &str) {
    digest.update((value.len() as u64).to_le_bytes());
    digest.update(value.as_bytes());
}
fn json_field(digest: &mut Sha256, value: &impl serde::Serialize) -> Result<()> {
    rsi_counters::observe!(Serialization);
    serde_json::to_writer(DigestWriter(digest), value)
        .map_err(|_| ProfileError::InvalidProgram("evaluated Profile hashing failed".into()))
}

impl ProfileCandidate {
    /// Hashes evaluated values without copying configuration or reevaluating sources.
    pub fn evaluated_digest(&self) -> Result<String> {
        rsi_counters::observe!(Fingerprinting);
        rsi_counters::observe!(Hashing);
        let mut digest = Sha256::new();
        digest.update(b"rsi-profile-evaluated-v1\0");
        let mut pending = Vec::new();
        let mut siblings = self.tree.as_slice();
        let mut depth = 0_u64;
        loop {
            let Some((node, rest)) = siblings.split_first() else {
                let Some(next) = pending.pop() else { break };
                (siblings, depth) = next;
                continue;
            };
            siblings = rest;
            digest.update(depth.to_le_bytes());
            field(&mut digest, node.id());
            match node {
                TreeNode::Plugin(plugin) => {
                    digest.update([0, u8::from(plugin.enabled)]);
                    field(&mut digest, plugin.entry.plugin().as_str());
                    let value = plugin.entry.config();
                    if let Some(bytes) = fixed_json_encoding(value) {
                        digest.update(bytes);
                    } else {
                        json_field(&mut digest, value)?;
                    }
                }
                TreeNode::Group(group) => {
                    digest.update([1, u8::from(group.enabled)]);
                    json_field(
                        &mut digest,
                        &(
                            group.isolation.local.as_slice(),
                            group.isolation.events.as_slice(),
                            group.isolation.portable.as_slice(),
                            group.isolation.named.as_slice(),
                        ),
                    )?;
                    if !group.children.is_empty() {
                        if !siblings.is_empty() {
                            pending.push((siblings, depth));
                        }
                        siblings = &group.children;
                        depth += 1;
                    }
                }
            }
            // Literal NUL cannot occur in JSON text, so adjacent JSON fields cannot alias.
            digest.update([0]);
        }
        Ok(hex_lower(digest.finalize().as_slice()))
    }
}
