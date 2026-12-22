//! How Go writes JSON, where that differs from serde.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// What a Wave object or block knows about itself, by keys like `term:theme`.
pub type Meta = Map<String, Value>;

/// The name of an object in Wave's store: `block:<uuid>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ORef {
    pub otype: String,
    pub oid: String,
}

impl ORef {
    pub fn new(otype: &str, oid: &str) -> Self {
        Self { otype: otype.into(), oid: oid.into() }
    }
}

impl fmt::Display for ORef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.otype.is_empty() || self.oid.is_empty() {
            return Ok(());
        }
        write!(f, "{}:{}", self.otype, self.oid)
    }
}

impl Serialize for ORef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ORef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.is_empty() {
            return Ok(Self::default());
        }
        let (otype, oid) =
            text.split_once(':').ok_or_else(|| serde::de::Error::custom(format!("not an object reference: {text}")))?;
        Ok(Self::new(otype, oid))
    }
}

/// Go writes a nil slice or map as `null`.
pub fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

pub fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::{Block, CommandBlockInputData, TermSize};

    #[test]
    fn go_nulls_are_empty_values() {
        let block: Block = serde_json::from_str(r#"{"oid":"b1","version":3,"meta":null,"subblockids":null}"#).unwrap();
        assert_eq!((block.oid.as_str(), block.version, block.meta.len()), ("b1", 3, 0));
    }

    #[test]
    fn empty_fields_are_left_out_as_go_does() {
        let size = CommandBlockInputData {
            block_id: "b1".into(),
            term_size: Some(TermSize { rows: 24, cols: 80 }),
            ..Default::default()
        };
        assert_eq!(serde_json::to_string(&size).unwrap(), r#"{"blockid":"b1","termsize":{"rows":24,"cols":80}}"#);
    }

    #[test]
    fn object_references_are_strings() {
        let block = ORef::new("block", "42");
        assert_eq!(serde_json::to_string(&block).unwrap(), r#""block:42""#);
        assert_eq!(serde_json::from_str::<ORef>(r#""block:42""#).unwrap(), block);
        assert_eq!(serde_json::from_str::<ORef>(r#""""#).unwrap(), ORef::default());
        assert!(serde_json::from_str::<ORef>(r#""block""#).is_err());
    }
}
