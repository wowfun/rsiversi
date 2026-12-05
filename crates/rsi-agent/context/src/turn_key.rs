//! Qualified internal projection coordinates; JSON map keys use one bounded tuple.
use rsi_agent_session_protocol::{SessionId, TurnId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct TurnKey {
    pub session: SessionId,
    pub turn: TurnId,
}
impl TurnKey {
    pub fn new(session: &SessionId, turn: &TurnId) -> Self {
        Self {
            session: session.clone(),
            turn: turn.clone(),
        }
    }

    pub fn encoded_len(&self) -> usize {
        // Neither validated identifier contains JSON quotes, escapes or control bytes.
        self.session.as_str().len() + self.turn.as_str().len() + br#""[\"\",\"\"]""#.len()
    }
}
impl Serialize for TurnKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!(r#"["{}","{}"]"#, self.session, self.turn))
    }
}

impl<'de> Deserialize<'de> for TurnKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > 4096 {
            return Err(serde::de::Error::custom(
                "projection coordinate exceeds its bound",
            ));
        }
        let (session, turn) = serde_json::from_str(&encoded).map_err(serde::de::Error::custom)?;
        Ok(Self { session, turn })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_encoding_and_weight_match_a_json_tuple_inside_a_string() {
        for id in [
            "x".to_owned(),
            "a.b_C-09:z".to_owned(),
            "z".repeat(rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES),
        ] {
            let key = TurnKey::new(&SessionId::new(&id).unwrap(), &TurnId::new(&id).unwrap());
            let tuple = serde_json::to_string(&(&key.session, &key.turn)).unwrap();
            let expected = serde_json::to_string(&tuple).unwrap();
            assert_eq!(serde_json::to_string(&key).unwrap(), expected);
            assert_eq!(key.encoded_len(), expected.len());
            assert_eq!(serde_json::from_str::<TurnKey>(&expected).unwrap(), key);
        }
    }
}
