use crate::domain::{
    CitationAnchor, ConflictId, ConflictRecord, ExcerptHash, KnowledgeNode, NodeId, NodeStatus,
    PatchOp, SourceId, TopicSlug, ValidationError, VaultPatch,
};
use crate::map_gen::{MapError, MapReport, plan_map_writes};
use crate::vault::{Vault, VaultError, atomic_write_batch, serialize_node_document};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;

#[derive(Debug)]
pub enum GateError {
    Validation(ValidationError),
    Vault(VaultError),
    Map(MapError),
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(error) => write!(f, "{error}"),
            Self::Vault(error) => write!(f, "{error}"),
            Self::Map(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for GateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Validation(error) => Some(error),
            Self::Vault(error) => Some(error),
            Self::Map(error) => Some(error),
        }
    }
}

impl From<ValidationError> for GateError {
    fn from(value: ValidationError) -> Self {
        Self::Validation(value)
    }
}

impl From<VaultError> for GateError {
    fn from(value: VaultError) -> Self {
        Self::Vault(value)
    }
}

impl From<MapError> for GateError {
    fn from(value: MapError) -> Self {
        Self::Map(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyReport {
    pub created_nodes: Vec<NodeId>,
    pub updated_nodes: Vec<NodeId>,
    pub superseded_nodes: Vec<NodeId>,
    pub conflicts: Vec<ConflictId>,
    pub map: MapReport,
}

struct ApplyPlan {
    files: Vec<(PathBuf, Vec<u8>)>,
    removals: Vec<PathBuf>,
    report: ApplyReport,
}

pub fn validate_and_apply(vault: &Vault, patch: &VaultPatch) -> Result<ApplyReport, GateError> {
    let plan = plan_apply(vault, patch)?;
    atomic_write_batch(&plan.files)?;
    for path in &plan.removals {
        fs::remove_file(path).map_err(|error| VaultError::Io {
            path: path.clone(),
            source: error,
        })?;
    }
    Ok(plan.report)
}

pub fn normalize_excerpt(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines = normalized
        .lines()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>();
    let Some(start) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .expect("start position implies a non-empty line");
    lines[start..=end].join("\n")
}

pub fn normalized_excerpt_hash(text: &str) -> ExcerptHash {
    ExcerptHash::from_bytes(normalize_excerpt(text).as_bytes())
}

pub fn extract_anchor(extracted: &str, anchor: &str) -> Result<String, ValidationError> {
    if anchor.trim().is_empty() {
        return Err(ValidationError::InvalidAnchor {
            anchor: anchor.to_owned(),
        });
    }
    if anchor.starts_with('L') {
        return extract_line_anchor(extracted, anchor);
    }
    extract_section_anchor(extracted, anchor)
}

pub fn conflict_id_for(
    topic: &TopicSlug,
    claim_a: &NodeId,
    claim_b: &NodeId,
    reason: &str,
) -> ConflictId {
    let mut input = Vec::new();
    for part in [
        topic.as_str().as_bytes(),
        claim_a.as_str().as_bytes(),
        claim_b.as_str().as_bytes(),
        reason.as_bytes(),
    ] {
        input.extend_from_slice(&(part.len() as u64).to_be_bytes());
        input.extend_from_slice(part);
    }
    let digest = Sha256::digest(&input);
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    ConflictId::parse(&ulid::Ulid::from_bytes(bytes).to_string())
        .expect("a ULID encoded by the ulid crate is valid")
}

fn plan_apply(vault: &Vault, patch: &VaultPatch) -> Result<ApplyPlan, GateError> {
    if patch.ops.is_empty() {
        return Err(ValidationError::EmptyPatch.into());
    }
    if patch.summary.trim().is_empty() {
        return Err(ValidationError::EmptyPatchSummary.into());
    }
    for source_id in &patch.batch_sources {
        if !vault.source_exists(source_id) {
            return Err(ValidationError::MissingBatchSource {
                source_id: source_id.clone(),
            }
            .into());
        }
    }

    let existing_nodes = vault.read_nodes()?;
    let existing_conflicts = vault.read_conflicts()?;
    let new_node_payloads = collect_new_node_payloads(patch, &existing_nodes)?;
    let created_conflict_ids = patch
        .ops
        .iter()
        .filter_map(|op| match op {
            PatchOp::CreateConflict {
                topic,
                claim_a,
                claim_b,
                reason,
            } => Some(conflict_id_for(topic, claim_a, claim_b, reason)),
            _ => None,
        })
        .collect::<BTreeSet<_>>();

    let mut source_cache = BTreeMap::new();
    for node in patch_payload_nodes(patch) {
        node.validate()?;
        validate_node_citations(vault, node, &mut source_cache)?;
        validate_node_references(node, &existing_nodes, &new_node_payloads)?;
        validate_node_status_references(
            node,
            &existing_nodes,
            &new_node_payloads,
            &existing_conflicts,
            &created_conflict_ids,
        )?;
    }

    let mut shadow = existing_nodes.clone();
    for (id, node) in &new_node_payloads {
        shadow.entry(id.clone()).or_insert_with(|| (*node).clone());
    }

    let mut planned_conflicts = BTreeMap::new();
    let mut created_nodes = Vec::new();
    let mut updated_nodes = Vec::new();
    let mut superseded_nodes = Vec::new();
    let mut conflict_ids = Vec::new();

    for op in &patch.ops {
        match op {
            PatchOp::CreateNode(node) => {
                created_nodes.push(node.id.clone());
            }
            PatchOp::UpdateNode { id, next, reason } => {
                validate_reason(reason)?;
                if next.id != *id {
                    return Err(ValidationError::UpdateIdMismatch {
                        expected: id.clone(),
                        actual: next.id.clone(),
                    }
                    .into());
                }
                if !shadow.contains_key(id) {
                    return Err(ValidationError::UnknownNode {
                        node_id: id.clone(),
                    }
                    .into());
                }
                shadow.insert(id.clone(), next.clone());
                updated_nodes.push(id.clone());
            }
            PatchOp::SupersedeNode {
                old_id,
                new_node,
                reason,
            } => {
                validate_reason(reason)?;
                if old_id == &new_node.id {
                    return Err(ValidationError::SelfSupersede {
                        node_id: old_id.clone(),
                    }
                    .into());
                }
                let Some(old_node) = shadow.get(old_id).cloned() else {
                    return Err(ValidationError::UnknownNode {
                        node_id: old_id.clone(),
                    }
                    .into());
                };
                match &old_node.status {
                    NodeStatus::Active => {}
                    NodeStatus::Superseded { by } if by == &new_node.id => {}
                    NodeStatus::Superseded { by } => {
                        return Err(ValidationError::InvalidSupersedeTarget {
                            node_id: old_id.clone(),
                            reason: format!("already superseded by {by}"),
                        }
                        .into());
                    }
                    NodeStatus::Conflicting { conflict_id } => {
                        return Err(ValidationError::InvalidSupersedeTarget {
                            node_id: old_id.clone(),
                            reason: format!("already conflicting in {conflict_id}"),
                        }
                        .into());
                    }
                    NodeStatus::Archived => {
                        return Err(ValidationError::InvalidSupersedeTarget {
                            node_id: old_id.clone(),
                            reason: "archived".to_owned(),
                        }
                        .into());
                    }
                }
                let mut replaced = old_node;
                replaced.status = NodeStatus::Superseded {
                    by: new_node.id.clone(),
                };
                shadow.insert(old_id.clone(), replaced);
                superseded_nodes.push(old_id.clone());
            }
            PatchOp::CreateConflict {
                topic,
                claim_a,
                claim_b,
                reason,
            } => {
                validate_reason(reason)?;
                if claim_a == claim_b {
                    return Err(ValidationError::InvalidConflictClaims {
                        reason: "claims are the same node".to_owned(),
                    }
                    .into());
                }
                if !shadow.contains_key(claim_a) {
                    return Err(ValidationError::UnknownNode {
                        node_id: claim_a.clone(),
                    }
                    .into());
                }
                if !shadow.contains_key(claim_b) {
                    return Err(ValidationError::UnknownNode {
                        node_id: claim_b.clone(),
                    }
                    .into());
                }
                let conflict_id = conflict_id_for(topic, claim_a, claim_b, reason);
                let record = ConflictRecord {
                    id: conflict_id.clone(),
                    topic: topic.clone(),
                    claim_a: claim_a.clone(),
                    claim_b: claim_b.clone(),
                    reason: reason.clone(),
                };
                record.validate()?;
                if let Some(existing) = existing_conflicts.get(&conflict_id)
                    && existing != &record
                {
                    return Err(ValidationError::ConflictIdMismatch {
                        conflict_id: conflict_id.clone(),
                    }
                    .into());
                }
                if let Some(planned) = planned_conflicts.get(&conflict_id)
                    && planned != &record
                {
                    return Err(ValidationError::ConflictIdMismatch {
                        conflict_id: conflict_id.clone(),
                    }
                    .into());
                }
                for claim in [claim_a, claim_b] {
                    let claim_node = shadow.get(claim).cloned().expect("claim existence checked");
                    match &claim_node.status {
                        NodeStatus::Active => {}
                        NodeStatus::Conflicting {
                            conflict_id: existing_id,
                        } if existing_id == &conflict_id => {}
                        NodeStatus::Conflicting {
                            conflict_id: existing_id,
                        } => {
                            return Err(ValidationError::InvalidConflictClaims {
                                reason: format!(
                                    "node {claim} already belongs to conflict {existing_id}"
                                ),
                            }
                            .into());
                        }
                        NodeStatus::Superseded { .. } => {
                            return Err(ValidationError::InvalidConflictClaims {
                                reason: format!("node {claim} is superseded"),
                            }
                            .into());
                        }
                        NodeStatus::Archived => {
                            return Err(ValidationError::InvalidConflictClaims {
                                reason: format!("node {claim} is archived"),
                            }
                            .into());
                        }
                    }
                    let mut next_claim = claim_node;
                    next_claim.status = NodeStatus::Conflicting {
                        conflict_id: conflict_id.clone(),
                    };
                    shadow.insert(claim.clone(), next_claim);
                }
                planned_conflicts.insert(conflict_id.clone(), record);
                conflict_ids.push(conflict_id);
            }
        }
    }

    let mut files = Vec::new();
    for (id, node) in &shadow {
        if existing_nodes.get(id) == Some(node) {
            continue;
        }
        let serialized = serialize_node_document(node)?;
        files.push((vault.node_path(id), serialized.into_bytes()));
    }
    for (id, record) in &planned_conflicts {
        if existing_conflicts.get(id) == Some(record) {
            continue;
        }
        let serialized =
            serde_json::to_string_pretty(record).map_err(|error| VaultError::Parse {
                path: vault.conflict_path(id),
                format: "JSON",
                message: error.to_string(),
            })?;
        files.push((
            vault.conflict_path(id),
            format!("{serialized}\n").into_bytes(),
        ));
    }

    let map_plan = plan_map_writes(vault, &shadow)?;
    files.extend(map_plan.files);
    let removals = map_plan.removals;

    Ok(ApplyPlan {
        files,
        removals,
        report: ApplyReport {
            created_nodes,
            updated_nodes,
            superseded_nodes,
            conflicts: conflict_ids,
            map: map_plan.report,
        },
    })
}

fn collect_new_node_payloads<'a>(
    patch: &'a VaultPatch,
    existing_nodes: &BTreeMap<NodeId, KnowledgeNode>,
) -> Result<BTreeMap<NodeId, &'a KnowledgeNode>, GateError> {
    let mut payloads = BTreeMap::new();
    for op in &patch.ops {
        let node = match op {
            PatchOp::CreateNode(node) => Some(node),
            PatchOp::SupersedeNode { new_node, .. } => Some(new_node),
            _ => None,
        };
        let Some(node) = node else {
            continue;
        };
        if payloads.insert(node.id.clone(), node).is_some() {
            return Err(ValidationError::DuplicateNode {
                node_id: node.id.clone(),
            }
            .into());
        }
        if let Some(existing) = existing_nodes.get(&node.id)
            && existing != node
        {
            return Err(ValidationError::DuplicateNode {
                node_id: node.id.clone(),
            }
            .into());
        }
    }
    Ok(payloads)
}

fn patch_payload_nodes(patch: &VaultPatch) -> Vec<&KnowledgeNode> {
    let mut nodes = Vec::new();
    for op in &patch.ops {
        match op {
            PatchOp::CreateNode(node) => nodes.push(node),
            PatchOp::UpdateNode { next, .. } => nodes.push(next),
            PatchOp::SupersedeNode { new_node, .. } => nodes.push(new_node),
            PatchOp::CreateConflict { .. } => {}
        }
    }
    nodes
}

fn validate_node_citations(
    vault: &Vault,
    node: &KnowledgeNode,
    source_cache: &mut BTreeMap<SourceId, String>,
) -> Result<(), GateError> {
    if node.citations.is_empty() {
        return Err(ValidationError::EmptyCitations {
            node_id: node.id.clone(),
        }
        .into());
    }
    for citation in &node.citations {
        validate_citation(vault, citation, source_cache)?;
    }
    Ok(())
}

fn validate_citation(
    vault: &Vault,
    citation: &CitationAnchor,
    source_cache: &mut BTreeMap<SourceId, String>,
) -> Result<(), GateError> {
    if !vault.source_exists(&citation.source_id) {
        return Err(ValidationError::MissingSource {
            source_id: citation.source_id.clone(),
        }
        .into());
    }
    if !source_cache.contains_key(&citation.source_id) {
        let extracted = vault.read_source_extracted(&citation.source_id)?;
        source_cache.insert(citation.source_id.clone(), extracted);
    }
    let extracted = source_cache
        .get(&citation.source_id)
        .expect("source cache inserted above");
    let excerpt = extract_anchor(extracted, &citation.anchor)?;
    if normalize_excerpt(&excerpt).is_empty() {
        return Err(ValidationError::InvalidAnchor {
            anchor: citation.anchor.clone(),
        }
        .into());
    }
    let actual = normalized_excerpt_hash(&excerpt);
    if actual != citation.excerpt_hash {
        return Err(ValidationError::ExcerptHashMismatch {
            source_id: citation.source_id.clone(),
            anchor: citation.anchor.clone(),
            expected: citation.excerpt_hash.clone(),
            actual,
        }
        .into());
    }
    Ok(())
}

fn validate_node_references(
    node: &KnowledgeNode,
    existing_nodes: &BTreeMap<NodeId, KnowledgeNode>,
    new_node_payloads: &BTreeMap<NodeId, &KnowledgeNode>,
) -> Result<(), ValidationError> {
    for edge in &node.links {
        if !existing_nodes.contains_key(&edge.target)
            && !new_node_payloads.contains_key(&edge.target)
        {
            return Err(ValidationError::UnknownLinkTarget {
                node_id: node.id.clone(),
                target: edge.target.clone(),
            });
        }
    }
    Ok(())
}

fn validate_node_status_references(
    node: &KnowledgeNode,
    existing_nodes: &BTreeMap<NodeId, KnowledgeNode>,
    new_node_payloads: &BTreeMap<NodeId, &KnowledgeNode>,
    existing_conflicts: &BTreeMap<ConflictId, ConflictRecord>,
    created_conflict_ids: &BTreeSet<ConflictId>,
) -> Result<(), ValidationError> {
    match &node.status {
        NodeStatus::Superseded { by } => {
            if by == &node.id {
                return Err(ValidationError::SelfSupersede {
                    node_id: node.id.clone(),
                });
            }
            if !existing_nodes.contains_key(by) && !new_node_payloads.contains_key(by) {
                return Err(ValidationError::UnknownSupersedeTarget {
                    node_id: node.id.clone(),
                    target: by.clone(),
                });
            }
        }
        NodeStatus::Conflicting { conflict_id } => {
            if !existing_conflicts.contains_key(conflict_id)
                && !created_conflict_ids.contains(conflict_id)
            {
                return Err(ValidationError::InvalidNode(format!(
                    "status references unknown conflict {conflict_id}"
                )));
            }
        }
        NodeStatus::Active | NodeStatus::Archived => {}
    }
    Ok(())
}

fn validate_reason(reason: &str) -> Result<(), ValidationError> {
    if reason.trim().is_empty() {
        return Err(ValidationError::InvalidNode(
            "operation reason is empty".to_owned(),
        ));
    }
    Ok(())
}

fn extract_line_anchor(extracted: &str, anchor: &str) -> Result<String, ValidationError> {
    let normalized = extracted.replace("\r\n", "\n").replace('\r', "\n");
    let lines = normalized.lines().collect::<Vec<_>>();
    let (start, end) = parse_line_range(anchor).ok_or_else(|| ValidationError::InvalidAnchor {
        anchor: anchor.to_owned(),
    })?;
    if start == 0 || end < start || end > lines.len() {
        return Err(ValidationError::AnchorOutOfRange {
            anchor: anchor.to_owned(),
        });
    }
    Ok(lines[start - 1..end].join("\n"))
}

fn parse_line_range(anchor: &str) -> Option<(usize, usize)> {
    let rest = anchor.strip_prefix('L')?;
    if let Some((start, end)) = rest.split_once("-L") {
        let start = start.parse::<usize>().ok()?;
        let end = end.parse::<usize>().ok()?;
        return Some((start, end));
    }
    let line = rest.parse::<usize>().ok()?;
    Some((line, line))
}

fn extract_section_anchor(extracted: &str, anchor: &str) -> Result<String, ValidationError> {
    let normalized = extracted.replace("\r\n", "\n").replace('\r', "\n");
    let lines = normalized.lines().collect::<Vec<_>>();
    let headings = markdown_headings(&lines);
    let anchor = anchor.strip_prefix("sec:").unwrap_or(anchor);
    let segments = anchor
        .split('>')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    if segments.is_empty() {
        return Err(ValidationError::InvalidAnchor {
            anchor: anchor.to_owned(),
        });
    }

    let mut search_start = 0_usize;
    let mut search_end = lines.len();
    let mut parent_level = 0_usize;
    let mut selected = None;
    let mut selected_end = lines.len();

    for segment in segments {
        let mut found = None;
        for heading in headings.iter().filter(|heading| {
            heading.line_index >= search_start
                && heading.line_index < search_end
                && heading.level > parent_level
        }) {
            if heading.title == segment {
                found = Some((heading.line_index, heading.level));
                break;
            }
        }
        let Some((line_index, level)) = found else {
            return Err(ValidationError::InvalidAnchor {
                anchor: anchor.to_owned(),
            });
        };
        let end = headings
            .iter()
            .filter(|heading| heading.line_index > line_index && heading.level <= level)
            .map(|heading| heading.line_index)
            .min()
            .unwrap_or(lines.len());
        search_start = line_index + 1;
        search_end = end;
        parent_level = level;
        selected = Some(line_index);
        selected_end = end;
    }

    let Some(start) = selected else {
        return Err(ValidationError::InvalidAnchor {
            anchor: anchor.to_owned(),
        });
    };
    if start >= selected_end {
        return Err(ValidationError::AnchorOutOfRange {
            anchor: anchor.to_owned(),
        });
    }
    Ok(lines[start..selected_end].join("\n"))
}

struct Heading<'a> {
    line_index: usize,
    level: usize,
    title: &'a str,
}

fn markdown_headings<'a>(lines: &[&'a str]) -> Vec<Heading<'a>> {
    let mut headings = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        let leading_spaces = line.len() - line.trim_start().len();
        if leading_spaces > 3 {
            continue;
        }
        let trimmed = line.trim_start();
        let level = trimmed.bytes().take_while(|byte| *byte == b'#').count();
        if !(1..=6).contains(&level) {
            continue;
        }
        let rest = &trimmed[level..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let mut title = rest.trim();
        if title.ends_with('#') {
            let without_closing = title.trim_end_matches('#').trim_end();
            if !without_closing.is_empty() {
                title = without_closing;
            }
        }
        if !title.is_empty() {
            headings.push(Heading {
                line_index,
                level,
                title,
            });
        }
    }
    headings
}
