use crate::domain::{KnowledgeNode, NodeId, NodeStatus, TopicSlug};
use crate::vault::{Vault, VaultError, atomic_write_batch};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;

#[derive(Debug)]
pub enum MapError {
    Vault(VaultError),
    BudgetExceeded {
        scope: &'static str,
        tokens: usize,
        budget: usize,
    },
    MissingFile(PathBuf),
    ContentMismatch(PathBuf),
    UnexpectedFile(PathBuf),
}

impl fmt::Display for MapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vault(error) => write!(f, "{error}"),
            Self::BudgetExceeded {
                scope,
                tokens,
                budget,
            } => write!(
                f,
                "{scope} map uses {tokens} approximate tokens, above the {budget} token budget"
            ),
            Self::MissingFile(path) => write!(f, "missing generated map file {}", path.display()),
            Self::ContentMismatch(path) => {
                write!(f, "generated map content differs at {}", path.display())
            }
            Self::UnexpectedFile(path) => write!(f, "stale generated map file {}", path.display()),
        }
    }
}

impl std::error::Error for MapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vault(error) => Some(error),
            _ => None,
        }
    }
}

impl From<VaultError> for MapError {
    fn from(value: VaultError) -> Self {
        Self::Vault(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapBuild {
    pub root: String,
    pub topic_maps: BTreeMap<TopicSlug, String>,
    pub split: bool,
    pub root_tokens: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapReport {
    pub split: bool,
    pub root_tokens: usize,
    pub topic_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapWritePlan {
    pub files: Vec<(PathBuf, Vec<u8>)>,
    pub removals: Vec<PathBuf>,
    pub report: MapReport,
}

pub fn approx_tokens(text: &str) -> usize {
    text.chars().count()
}

pub fn build_maps<'a>(
    nodes: impl IntoIterator<Item = &'a KnowledgeNode>,
    root_budget: usize,
    topic_budget: usize,
) -> Result<MapBuild, MapError> {
    let mut by_topic: BTreeMap<TopicSlug, Vec<&KnowledgeNode>> = BTreeMap::new();
    for node in nodes {
        if !matches!(
            node.status,
            NodeStatus::Active | NodeStatus::Conflicting { .. }
        ) {
            continue;
        }
        let unique_topics = node.topics.iter().collect::<BTreeSet<_>>();
        for topic in unique_topics {
            by_topic.entry(topic.clone()).or_default().push(node);
        }
    }
    for topic_nodes in by_topic.values_mut() {
        topic_nodes.sort_by(|left, right| left.id.cmp(&right.id));
    }

    let detailed_root = render_root_detailed(&by_topic);
    if approx_tokens(&detailed_root) <= root_budget {
        return Ok(MapBuild {
            root_tokens: approx_tokens(&detailed_root),
            root: detailed_root,
            topic_maps: BTreeMap::new(),
            split: false,
        });
    }

    let mut topic_maps = BTreeMap::new();
    for (topic, topic_nodes) in &by_topic {
        let detailed = render_topic_detailed(topic, topic_nodes);
        let content = if approx_tokens(&detailed) <= topic_budget {
            detailed
        } else {
            let compact = render_topic_compact(topic, topic_nodes);
            if approx_tokens(&compact) <= topic_budget {
                compact
            } else {
                let minimal = render_topic_minimal(topic, topic_nodes);
                if approx_tokens(&minimal) > topic_budget {
                    return Err(MapError::BudgetExceeded {
                        scope: "topic",
                        tokens: approx_tokens(&minimal),
                        budget: topic_budget,
                    });
                }
                minimal
            }
        };
        topic_maps.insert(topic.clone(), content);
    }

    let compact_root = render_root_compact(&by_topic);
    let root = if approx_tokens(&compact_root) <= root_budget {
        compact_root
    } else {
        let minimal_root = render_root_minimal(&by_topic);
        if approx_tokens(&minimal_root) > root_budget {
            return Err(MapError::BudgetExceeded {
                scope: "root",
                tokens: approx_tokens(&minimal_root),
                budget: root_budget,
            });
        }
        minimal_root
    };
    let root_tokens = approx_tokens(&root);
    Ok(MapBuild {
        root,
        topic_maps,
        split: true,
        root_tokens,
    })
}

pub fn plan_map_writes(
    vault: &Vault,
    nodes: &BTreeMap<NodeId, KnowledgeNode>,
) -> Result<MapWritePlan, MapError> {
    let build = build_maps(
        nodes.values(),
        vault.config().budgets.root_map_max_tokens,
        vault.config().budgets.topic_map_max_tokens,
    )?;
    let mut files = Vec::new();
    for (topic, content) in &build.topic_maps {
        let path = vault.maps_dir().join(format!("{topic}.md"));
        if fs::read_to_string(&path).ok().as_deref() != Some(content.as_str()) {
            files.push((path, content.as_bytes().to_vec()));
        }
    }
    let root_path = vault.maps_dir().join("MAP.md");
    if fs::read_to_string(&root_path).ok().as_deref() != Some(build.root.as_str()) {
        files.push((root_path, build.root.into_bytes()));
    }
    let removals = stale_topic_maps(vault, &build.topic_maps)?;
    Ok(MapWritePlan {
        files,
        removals,
        report: MapReport {
            split: build.split,
            root_tokens: build.root_tokens,
            topic_count: build.topic_maps.len(),
        },
    })
}

pub fn rebuild_maps(vault: &Vault) -> Result<MapReport, MapError> {
    let nodes = vault.read_nodes()?;
    let plan = plan_map_writes(vault, &nodes)?;
    write_map_plan(&plan)?;
    Ok(plan.report)
}

pub fn validate_maps(vault: &Vault) -> Result<MapReport, MapError> {
    let nodes = vault.read_nodes()?;
    let build = build_maps(
        nodes.values(),
        vault.config().budgets.root_map_max_tokens,
        vault.config().budgets.topic_map_max_tokens,
    )?;
    let mut expected = BTreeMap::new();
    expected.insert(vault.maps_dir().join("MAP.md"), build.root.clone());
    for (topic, content) in &build.topic_maps {
        expected.insert(
            vault.maps_dir().join(format!("{topic}.md")),
            content.clone(),
        );
    }
    for (path, content) in &expected {
        if !path.is_file() {
            return Err(MapError::MissingFile(path.clone()));
        }
        let actual = fs::read_to_string(path).map_err(|error| VaultError::Io {
            path: path.clone(),
            source: error,
        })?;
        if actual != *content {
            return Err(MapError::ContentMismatch(path.clone()));
        }
    }
    if let Some(path) = stale_topic_maps(vault, &build.topic_maps)?
        .into_iter()
        .next()
    {
        return Err(MapError::UnexpectedFile(path));
    }
    Ok(MapReport {
        split: build.split,
        root_tokens: build.root_tokens,
        topic_count: build.topic_maps.len(),
    })
}

pub fn write_map_plan(plan: &MapWritePlan) -> Result<(), MapError> {
    if !plan.files.is_empty() {
        atomic_write_batch(&plan.files)?;
    }
    for path in &plan.removals {
        fs::remove_file(path).map_err(|error| VaultError::Io {
            path: path.clone(),
            source: error,
        })?;
    }
    Ok(())
}

fn stale_topic_maps(
    vault: &Vault,
    expected: &BTreeMap<TopicSlug, String>,
) -> Result<Vec<PathBuf>, MapError> {
    let directory = vault.maps_dir();
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut paths = fs::read_dir(&directory)
        .map_err(|error| VaultError::Io {
            path: directory.clone(),
            source: error,
        })?
        .collect::<Result<Vec<_>, std::io::Error>>()
        .map_err(|error| VaultError::Io {
            path: directory.clone(),
            source: error,
        })?;
    paths.sort_by_key(|entry| entry.path());
    let mut stale = Vec::new();
    for entry in paths {
        let path = entry.path();
        if path.file_name().and_then(|value| value.to_str()) == Some("MAP.md") {
            continue;
        }
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let Ok(topic) = TopicSlug::parse(stem) else {
            continue;
        };
        if !expected.contains_key(&topic) {
            stale.push(path);
        }
    }
    Ok(stale)
}

fn render_root_detailed(by_topic: &BTreeMap<TopicSlug, Vec<&KnowledgeNode>>) -> String {
    let mut output = String::from("# Knowledge Map\n");
    for (topic, nodes) in by_topic {
        output.push_str(&format!("\n## {topic}\n\n"));
        for node in nodes {
            push_node_line(&mut output, node, true);
        }
    }
    output
}

fn render_root_compact(by_topic: &BTreeMap<TopicSlug, Vec<&KnowledgeNode>>) -> String {
    let mut output = String::from("# Knowledge Map\n");
    for (topic, nodes) in by_topic {
        output.push_str(&format!(
            "\n- [{topic}]({topic}.md) - {} {}",
            nodes.len(),
            node_word(nodes.len())
        ));
    }
    output.push('\n');
    output
}

fn render_root_minimal(by_topic: &BTreeMap<TopicSlug, Vec<&KnowledgeNode>>) -> String {
    let mut output = String::from("# Knowledge Map\n");
    for (topic, nodes) in by_topic {
        output.push_str(&format!("\n{topic} {}", nodes.len()));
    }
    output.push('\n');
    output
}

fn render_topic_detailed(topic: &TopicSlug, nodes: &[&KnowledgeNode]) -> String {
    let mut output = format!("# Topic: {topic}\n\n");
    for node in nodes {
        push_node_line(&mut output, node, true);
    }
    output
}

fn render_topic_compact(topic: &TopicSlug, nodes: &[&KnowledgeNode]) -> String {
    let mut output = format!("# Topic: {topic}\n\n");
    for node in nodes {
        push_node_line(&mut output, node, false);
    }
    output
}

fn render_topic_minimal(topic: &TopicSlug, nodes: &[&KnowledgeNode]) -> String {
    let mut output = format!("# Topic: {topic}\n\n");
    for node in nodes {
        output.push_str(&format!("- `{}`\n", node.id));
    }
    output
}

fn push_node_line(output: &mut String, node: &KnowledgeNode, include_summary: bool) {
    let kind = match node.kind {
        crate::domain::NodeKind::Fact => "fact",
        crate::domain::NodeKind::Concept => "concept",
        crate::domain::NodeKind::Decision => "decision",
        crate::domain::NodeKind::Procedure => "procedure",
        crate::domain::NodeKind::Entity => "entity",
    };
    let confidence = match node.confidence {
        crate::domain::Confidence::High => "high",
        crate::domain::Confidence::Medium => "medium",
        crate::domain::Confidence::Low => "low",
    };
    output.push_str(&format!(
        "- `{}` {kind}/{confidence} - {}",
        node.id,
        single_line(&node.title)
    ));
    if include_summary {
        output.push_str(&format!(" - {}", single_line(&node.summary)));
    }
    output.push('\n');
}

fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

fn node_word(count: usize) -> &'static str {
    if count == 1 { "node" } else { "nodes" }
}
