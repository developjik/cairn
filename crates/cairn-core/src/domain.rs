use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    InvalidSourceId(String),
    InvalidNodeId(String),
    InvalidConflictId(String),
    InvalidTopicSlug(String),
    InvalidExcerptHash(String),
    InvalidNode(String),
    InvalidConflict(String),
    InvalidSourceRecord(String),
    EmptyCitations {
        node_id: NodeId,
    },
    EmptyPatch,
    EmptyPatchSummary,
    MissingBatchSource {
        source_id: SourceId,
    },
    MissingSource {
        source_id: SourceId,
    },
    InvalidAnchor {
        anchor: String,
    },
    AnchorOutOfRange {
        anchor: String,
    },
    ExcerptHashMismatch {
        source_id: SourceId,
        anchor: String,
        expected: ExcerptHash,
        actual: ExcerptHash,
    },
    DuplicateNode {
        node_id: NodeId,
    },
    UnknownNode {
        node_id: NodeId,
    },
    UnknownLinkTarget {
        node_id: NodeId,
        target: NodeId,
    },
    UnknownSupersedeTarget {
        node_id: NodeId,
        target: NodeId,
    },
    UpdateIdMismatch {
        expected: NodeId,
        actual: NodeId,
    },
    SelfSupersede {
        node_id: NodeId,
    },
    InvalidSupersedeTarget {
        node_id: NodeId,
        reason: String,
    },
    InvalidConflictClaims {
        reason: String,
    },
    ConflictIdMismatch {
        conflict_id: ConflictId,
    },
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSourceId(value) => write!(f, "invalid source id: {value}"),
            Self::InvalidNodeId(value) => write!(f, "invalid node id: {value}"),
            Self::InvalidConflictId(value) => write!(f, "invalid conflict id: {value}"),
            Self::InvalidTopicSlug(value) => write!(f, "invalid topic slug: {value}"),
            Self::InvalidExcerptHash(value) => write!(f, "invalid excerpt hash: {value}"),
            Self::InvalidNode(reason) => write!(f, "invalid node: {reason}"),
            Self::InvalidConflict(reason) => write!(f, "invalid conflict: {reason}"),
            Self::InvalidSourceRecord(reason) => write!(f, "invalid source record: {reason}"),
            Self::EmptyCitations { node_id } => write!(f, "node {node_id} has no citations"),
            Self::EmptyPatch => write!(f, "patch has no operations"),
            Self::EmptyPatchSummary => write!(f, "patch summary is empty"),
            Self::MissingBatchSource { source_id } => {
                write!(f, "batch source {source_id} does not exist")
            }
            Self::MissingSource { source_id } => write!(f, "source {source_id} does not exist"),
            Self::InvalidAnchor { anchor } => write!(f, "invalid citation anchor: {anchor}"),
            Self::AnchorOutOfRange { anchor } => {
                write!(f, "citation anchor is outside the source: {anchor}")
            }
            Self::ExcerptHashMismatch {
                source_id,
                anchor,
                expected,
                actual,
            } => write!(
                f,
                "excerpt hash mismatch for {source_id} at {anchor}: expected {expected}, got {actual}"
            ),
            Self::DuplicateNode { node_id } => write!(f, "duplicate node id: {node_id}"),
            Self::UnknownNode { node_id } => write!(f, "unknown node id: {node_id}"),
            Self::UnknownLinkTarget { node_id, target } => {
                write!(f, "node {node_id} links to unknown node {target}")
            }
            Self::UnknownSupersedeTarget { node_id, target } => {
                write!(f, "node {node_id} is superseded by unknown node {target}")
            }
            Self::UpdateIdMismatch { expected, actual } => {
                write!(f, "update targets {expected}, but payload id is {actual}")
            }
            Self::SelfSupersede { node_id } => write!(f, "node {node_id} cannot supersede itself"),
            Self::InvalidSupersedeTarget { node_id, reason } => {
                write!(f, "cannot supersede node {node_id}: {reason}")
            }
            Self::InvalidConflictClaims { reason } => {
                write!(f, "invalid conflict claims: {reason}")
            }
            Self::ConflictIdMismatch { conflict_id } => {
                write!(
                    f,
                    "conflict {conflict_id} already exists with different contents"
                )
            }
        }
    }
}

impl std::error::Error for ValidationError {}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(crate) fn valid_ulid(value: &str) -> bool {
    const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    value.len() == 26
        && value.bytes().all(|byte| CROCKFORD.contains(&byte))
        && ulid::Ulid::from_string(value).is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(String);

impl SourceId {
    pub fn parse(value: &str) -> Result<Self, ValidationError> {
        if valid_sha256_hex(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ValidationError::InvalidSourceId(value.to_owned()))
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(sha256_hex(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for SourceId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SourceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExcerptHash(String);

impl ExcerptHash {
    pub fn parse(value: &str) -> Result<Self, ValidationError> {
        if valid_sha256_hex(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ValidationError::InvalidExcerptHash(value.to_owned()))
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(sha256_hex(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExcerptHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ExcerptHash {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ExcerptHash {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(String);

impl NodeId {
    pub fn new() -> Self {
        Self(ulid::Ulid::generate().to_string())
    }

    pub fn parse(value: &str) -> Result<Self, ValidationError> {
        if valid_ulid(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ValidationError::InvalidNodeId(value.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for NodeId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for NodeId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for NodeId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConflictId(String);

impl ConflictId {
    pub fn parse(value: &str) -> Result<Self, ValidationError> {
        if valid_ulid(value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(ValidationError::InvalidConflictId(value.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ConflictId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ConflictId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ConflictId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicSlug(String);

impl TopicSlug {
    pub fn parse(value: &str) -> Result<Self, ValidationError> {
        let valid = !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && value.as_bytes()[0].is_ascii_alphanumeric()
            && value.as_bytes()[value.len() - 1].is_ascii_alphanumeric()
            && !value.contains("--");
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(ValidationError::InvalidTopicSlug(value.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TopicSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for TopicSlug {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TopicSlug {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Fact,
    Concept,
    Decision,
    Procedure,
    Entity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeRel {
    Supports,
    Contradicts,
    RelatesTo,
    DependsOn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NodeStatus {
    Active,
    Superseded { by: NodeId },
    Conflicting { conflict_id: ConflictId },
    Archived,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationAnchor {
    pub source_id: SourceId,
    pub anchor: String,
    pub excerpt_hash: ExcerptHash,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub rel: EdgeRel,
    pub target: NodeId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KnowledgeNode {
    pub id: NodeId,
    pub kind: NodeKind,
    pub title: String,
    pub summary: String,
    pub status: NodeStatus,
    pub confidence: Confidence,
    pub valid_until: Option<String>,
    pub topics: Vec<TopicSlug>,
    pub entities: Vec<String>,
    pub citations: Vec<CitationAnchor>,
    pub links: Vec<Edge>,
    pub body: String,
    pub updated_at: u64,
}

impl KnowledgeNode {
    pub fn validate(&self) -> Result<(), ValidationError> {
        let title_len = self.title.chars().count();
        if self.title.is_empty() {
            return Err(ValidationError::InvalidNode("title is empty".to_owned()));
        }
        if title_len > 120 {
            return Err(ValidationError::InvalidNode(format!(
                "title is {title_len} characters, above the 120 character limit"
            )));
        }
        if self.title.contains('\n') || self.title.contains('\r') {
            return Err(ValidationError::InvalidNode(
                "title contains a newline".to_owned(),
            ));
        }
        let summary_len = self.summary.chars().count();
        if self.summary.is_empty() {
            return Err(ValidationError::InvalidNode("summary is empty".to_owned()));
        }
        if summary_len > 400 {
            return Err(ValidationError::InvalidNode(format!(
                "summary is {summary_len} characters, above the 400 character limit"
            )));
        }
        if let Some(valid_until) = &self.valid_until
            && !valid_date(valid_until)
        {
            return Err(ValidationError::InvalidNode(format!(
                "valid_until is not a YYYY-MM-DD date: {valid_until}"
            )));
        }
        if self.topics.is_empty() {
            return Err(ValidationError::InvalidNode("topics is empty".to_owned()));
        }
        if self.entities.iter().any(|entity| entity.trim().is_empty()) {
            return Err(ValidationError::InvalidNode(
                "entities contains an empty value".to_owned(),
            ));
        }
        if self
            .citations
            .iter()
            .any(|citation| citation.anchor.trim().is_empty())
        {
            return Err(ValidationError::InvalidNode(
                "citations contains an empty anchor".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct KnowledgeNodeWire {
    id: NodeId,
    kind: NodeKind,
    title: String,
    summary: String,
    status: NodeStatus,
    confidence: Confidence,
    valid_until: Option<String>,
    topics: Vec<TopicSlug>,
    entities: Vec<String>,
    citations: Vec<CitationAnchor>,
    links: Vec<Edge>,
    body: String,
    updated_at: u64,
}

impl TryFrom<KnowledgeNodeWire> for KnowledgeNode {
    type Error = ValidationError;

    fn try_from(value: KnowledgeNodeWire) -> Result<Self, Self::Error> {
        let node = Self {
            id: value.id,
            kind: value.kind,
            title: value.title,
            summary: value.summary,
            status: value.status,
            confidence: value.confidence,
            valid_until: value.valid_until,
            topics: value.topics,
            entities: value.entities,
            citations: value.citations,
            links: value.links,
            body: value.body,
            updated_at: value.updated_at,
        };
        node.validate()?;
        Ok(node)
    }
}

impl<'de> Deserialize<'de> for KnowledgeNode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = KnowledgeNodeWire::deserialize(deserializer)?;
        Self::try_from(wire).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "data", rename_all = "snake_case")]
pub enum PatchOp {
    CreateNode(KnowledgeNode),
    UpdateNode {
        id: NodeId,
        next: KnowledgeNode,
        reason: String,
    },
    SupersedeNode {
        old_id: NodeId,
        new_node: KnowledgeNode,
        reason: String,
    },
    CreateConflict {
        topic: TopicSlug,
        claim_a: NodeId,
        claim_b: NodeId,
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultPatch {
    pub batch_sources: Vec<SourceId>,
    pub summary: String,
    pub ops: Vec<PatchOp>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictRecord {
    pub id: ConflictId,
    pub topic: TopicSlug,
    pub claim_a: NodeId,
    pub claim_b: NodeId,
    pub reason: String,
}

impl ConflictRecord {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.claim_a == self.claim_b {
            return Err(ValidationError::InvalidConflict(
                "claims are the same node".to_owned(),
            ));
        }
        if self.reason.trim().is_empty() {
            return Err(ValidationError::InvalidConflict(
                "reason is empty".to_owned(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRecord {
    pub id: SourceId,
    pub original_name: String,
    pub extension: String,
    pub byte_len: u64,
    pub extracted_len: u64,
    pub ingested_at: u64,
}

impl SourceRecord {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.original_name.trim().is_empty() {
            return Err(ValidationError::InvalidSourceRecord(
                "original_name is empty".to_owned(),
            ));
        }
        if self.extension.contains(['/', '\\', '.']) {
            return Err(ValidationError::InvalidSourceRecord(format!(
                "extension contains a path or dot character: {}",
                self.extension
            )));
        }
        Ok(())
    }
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return false;
    }
    let year = value[0..4].parse::<u32>().ok();
    let month = value[5..7].parse::<u32>().ok();
    let day = value[8..10].parse::<u32>().ok();
    let (Some(year), Some(month), Some(day)) = (year, month, day) else {
        return false;
    };
    if !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap_year =
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap_year => 29,
        2 => 28,
        _ => return false,
    };
    day <= days_in_month
}
