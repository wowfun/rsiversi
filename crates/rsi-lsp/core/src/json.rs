use crate::{Error, Result};

pub(super) fn decode(bytes: &[u8]) -> Result<serde_json::Value> {
    rsi_meta_contract::decode_unique_json(bytes, 32, 65_536, |_| Ok(()))
        .map_err(|_| Error::Protocol)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractions_at_maximum_depth_count_as_one_value() {
        let nested = format!("{}1.25{}", "[".repeat(32), "]".repeat(32));
        assert_eq!(decode(nested.as_bytes()).unwrap().to_string(), nested);
        assert!(decode(format!("[{nested}]").as_bytes()).is_err());
    }

    #[test]
    fn rejects_ambiguous_nested_objects_and_excess_depth_before_normalization() {
        assert!(decode(br#"{"result":{"uri":"safe","uri":"other"}}"#).is_err());
        assert!(decode(format!("{}0{}", "[".repeat(34), "]".repeat(34)).as_bytes()).is_err());
        assert!(decode(br#"{"jsonrpc":"2.0","id":1,"result":null}"#).is_ok());
    }
}
