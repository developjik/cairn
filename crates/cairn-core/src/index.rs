use crate::domain::{KnowledgeNode, NodeId, NodeStatus, ValidationError, sha256_hex};
use crate::vault::{Vault, VaultError, parse_node_document};
use rusqlite::{Connection, OpenFlags, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const WORD_WEIGHT: f64 = 1.0;
pub const TRIGRAM_WEIGHT: f64 = 0.7;
pub const LIKE_WEIGHT: f64 = 0.5;
pub const GRAPH_EXPANSION_FACTOR: f64 = 0.5;

const DIRECT_SEEDS: usize = 12;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS files (
	rel_path TEXT PRIMARY KEY,
	sha256 TEXT NOT NULL,
	kind TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS nodes (
	id TEXT PRIMARY KEY,
	kind TEXT NOT NULL,
	title TEXT NOT NULL,
	summary TEXT NOT NULL,
	status TEXT NOT NULL,
	superseded_by TEXT,
	confidence TEXT NOT NULL,
	valid_until TEXT,
	topics_json TEXT NOT NULL,
	entities_json TEXT NOT NULL,
	updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS edges (
	from_id TEXT NOT NULL,
	rel TEXT NOT NULL,
	to_id TEXT NOT NULL,
	PRIMARY KEY (from_id, rel, to_id)
);

CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts_word USING fts5(
	node_id UNINDEXED, title, summary, entities, body,
	tokenize = 'unicode61 remove_diacritics 2'
);

CREATE VIRTUAL TABLE IF NOT EXISTS nodes_fts_trigram USING fts5(
	node_id UNINDEXED, title, summary, entities, body,
	tokenize = 'trigram'
);

CREATE TABLE IF NOT EXISTS sections (
	node_id TEXT NOT NULL,
	ord INTEGER NOT NULL,
	heading TEXT NOT NULL,
	body TEXT NOT NULL,
	PRIMARY KEY (node_id, ord)
);

CREATE VIRTUAL TABLE IF NOT EXISTS sections_fts USING fts5(
	node_id UNINDEXED, heading, body,
	tokenize = 'trigram'
);
"#;

const JOSA: &[&str] = &[
    "에서는",
    "으로부터",
    "에게서",
    "까지는",
    "부터는",
    "이라고는",
    "으로는",
    "에서도",
    "에서만",
    "이라도",
    "이지만",
    "지지만",
    "이므로",
    "으므로",
    "이라서",
    "이란",
    "에게",
    "에서",
    "으로",
    "까지",
    "부터",
    "보다",
    "처럼",
    "마다",
    "이나",
    "라도",
    "이랑",
    "하고",
    "이며",
    "이고",
    "에는",
    "에도",
    "에만",
    "와는",
    "과는",
    "이다",
    "만",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "의",
    "에",
    "로",
    "도",
    "과",
    "와",
    "께",
    "게",
    "랑",
];

#[derive(Debug)]
pub enum IndexError {
    Io { path: PathBuf, source: io::Error },
    Sqlite(rusqlite::Error),
    Vault(VaultError),
    Validation(ValidationError),
    Parse { path: PathBuf, message: String },
    Serialize(String),
    Corrupt(String),
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "I/O error at {}: {source}", path.display()),
            Self::Sqlite(error) => write!(f, "SQLite index error: {error}"),
            Self::Vault(error) => write!(f, "{error}"),
            Self::Validation(error) => write!(f, "{error}"),
            Self::Parse { path, message } => {
                write!(f, "cannot index {}: {message}", path.display())
            }
            Self::Serialize(message) => write!(f, "cannot serialize index value: {message}"),
            Self::Corrupt(message) => write!(f, "corrupt search index: {message}"),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Sqlite(error) => Some(error),
            Self::Vault(error) => Some(error),
            Self::Validation(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for IndexError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<VaultError> for IndexError {
    fn from(value: VaultError) -> Self {
        Self::Vault(value)
    }
}

impl From<ValidationError> for IndexError {
    fn from(value: ValidationError) -> Self {
        Self::Validation(value)
    }
}

fn io_error(path: &Path, source: io::Error) -> IndexError {
    IndexError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub scanned: usize,
    pub indexed: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub rebuilt: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub node_id: NodeId,
    pub title: String,
    pub summary: String,
    pub score: f64,
    pub expanded: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SectionHit {
    pub node_id: NodeId,
    pub heading: String,
    pub score: f64,
}

pub fn index_db_path(vault_root: &Path) -> PathBuf {
    vault_root.join(".cairn").join("index.sqlite")
}

pub struct SearchIndex {
    root: PathBuf,
    db_path: PathBuf,
    conn: Connection,
    reset: bool,
}

impl SearchIndex {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, IndexError> {
        let root = root.as_ref().to_path_buf();
        let db_path = index_db_path(&root);
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        }
        let existed = db_path.exists();
        let mut reset = !existed;
        let conn = match open_and_validate(&db_path) {
            Ok(conn) => conn,
            Err(error) if existed && !is_busy_error(&error) => {
                reset = true;
                remove_database_files(&db_path)?;
                let conn = Connection::open(&db_path)?;
                configure_connection(&conn)?;
                initialize_connection(&conn)?;
                conn
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            root,
            db_path,
            conn,
            reset,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn recreate(&mut self) -> Result<(), IndexError> {
        let placeholder = Connection::open_in_memory()?;
        let old = std::mem::replace(&mut self.conn, placeholder);
        drop(old);
        remove_database_files(&self.db_path)?;
        let conn = Connection::open(&self.db_path)?;
        configure_connection(&conn)?;
        initialize_connection(&conn)?;
        self.conn = conn;
        self.reset = true;
        Ok(())
    }

    pub fn sync(&mut self, vault: &Vault) -> Result<SyncReport, IndexError> {
        if verify_connection(&self.conn).is_err() {
            self.recreate()?;
        }
        let rebuilt_on_open = self.reset;
        match self.sync_once(vault) {
            Ok(mut report) => {
                report.rebuilt = rebuilt_on_open;
                self.reset = false;
                Ok(report)
            }
            Err(error) if matches!(&error, IndexError::Sqlite(_)) && !is_busy_error(&error) => {
                self.recreate()?;
                let mut report = self.sync_once(vault)?;
                report.rebuilt = true;
                self.reset = false;
                Ok(report)
            }
            Err(error) => Err(error),
        }
    }

    fn sync_once(&mut self, vault: &Vault) -> Result<SyncReport, IndexError> {
        let disk = scan_disk_nodes(vault.root())?;
        let db_files = load_indexed_files(&self.conn)?;

        let mut removed = Vec::new();
        for rel_path in db_files.keys() {
            if !disk.contains_key(rel_path) {
                removed.push(rel_path.clone());
            }
        }
        let mut changed = Vec::new();
        let mut unchanged = 0_usize;
        for (rel_path, file) in &disk {
            match db_files.get(rel_path) {
                Some(hash) if hash == &file.sha256 => unchanged += 1,
                _ => changed.push(file),
            }
        }

        let tx = self.conn.transaction()?;
        for rel_path in &removed {
            let node_id = node_id_from_rel_path(rel_path)?;
            delete_node_data(&tx, node_id.as_str())?;
            tx.execute("DELETE FROM files WHERE rel_path = ?1", params![rel_path])?;
        }
        for file in &changed {
            let node = parse_disk_node(file)?;
            index_node(&tx, &node)?;
            tx.execute(
                "INSERT INTO files (rel_path, sha256, kind) VALUES (?1, ?2, 'node')
                 ON CONFLICT(rel_path) DO UPDATE SET sha256 = excluded.sha256, kind = excluded.kind",
                params![file.rel_path, file.sha256],
            )?;
        }
        tx.commit()?;

        Ok(SyncReport {
            scanned: disk.len(),
            indexed: changed.len(),
            removed: removed.len(),
            unchanged,
            rebuilt: false,
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, IndexError> {
        search_connection(&self.conn, query, limit)
    }

    pub fn search_sections(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SectionHit>, IndexError> {
        search_sections_connection(&self.conn, query, limit)
    }

    pub fn node_count(&self) -> Result<usize, IndexError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM nodes", [], |row| row.get(0))?;
        Ok(count as usize)
    }
}

fn visible_node_ids(conn: &Connection) -> Result<BTreeSet<String>, IndexError> {
    let mut statement =
        conn.prepare("SELECT id FROM nodes WHERE status NOT IN ('superseded', 'archived')")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<Result<BTreeSet<_>, _>>()?)
}

fn markdown_sections(default_heading: &str, body: &str) -> Vec<(String, String)> {
    let mut sections = Vec::new();
    let mut heading = default_heading.to_owned();
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim_start();
        let level = trimmed.chars().take_while(|ch| *ch == '#').count();
        if (1..=6).contains(&level) && trimmed.chars().nth(level) == Some(' ') {
            let text = lines.join("\n").trim().to_owned();
            if !text.is_empty() || !heading.is_empty() {
                sections.push((heading.clone(), text));
            }
            lines.clear();
            heading = trimmed[level..].trim().to_owned();
            continue;
        }
        lines.push(line);
    }
    let text = lines.join("\n").trim().to_owned();
    if !text.is_empty() || sections.is_empty() {
        sections.push((heading, text));
    }
    sections
}

fn search_sections_connection(
    conn: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<SectionHit>, IndexError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let tokens = query_tokens(trimmed);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let visible = visible_node_ids(conn)?;
    let mut scores: BTreeMap<(String, String), f64> = BTreeMap::new();
    let meaningful_chars = trimmed.chars().filter(|ch| !ch.is_whitespace()).count();
    if meaningful_chars >= 3
        && let Some(expression) = trigram_match_expression(&tokens)
    {
        let sql = "SELECT node_id, heading, bm25(sections_fts, 0.0, 3.0, 2.0)
                   FROM sections_fts
                   WHERE sections_fts MATCH ?1";
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query(params![expression])?;
        let mut heading_stmt = conn.prepare("SELECT heading FROM sections WHERE node_id = ?1")?;
        while let Some(row) = rows.next()? {
            let node_id: String = row.get(0)?;
            if !visible.contains(&node_id) {
                continue;
            }
            let compact_heading: String = row.get(1)?;
            let rank: f64 = row.get(2)?;
            let heading = heading_stmt
                .query_map(params![node_id], |row| row.get::<_, String>(0))?
                .filter_map(Result::ok)
                .find(|heading| compact_text(heading) == compact_heading)
                .unwrap_or(compact_heading);
            let score = (-rank).max(f64::EPSILON);
            *scores.entry((node_id, heading)).or_insert(0.0) += score;
        }
    }
    if scores.is_empty() {
        for token in &tokens {
            let stripped = strip_josa(token);
            let needle = if stripped.chars().count() >= 2 {
                stripped
            } else {
                token.clone()
            };
            let pattern = format!("%{}%", escape_like(&needle.to_lowercase()));
            let mut stmt = conn.prepare(
                "SELECT node_id, heading FROM sections
                 WHERE lower(heading) LIKE ?1 ESCAPE '!'
                    OR lower(body) LIKE ?1 ESCAPE '!'",
            )?;
            let mut rows = stmt.query(params![pattern])?;
            while let Some(row) = rows.next()? {
                let node_id: String = row.get(0)?;
                if !visible.contains(&node_id) {
                    continue;
                }
                let heading: String = row.get(1)?;
                *scores.entry((node_id, heading)).or_insert(0.0) += LIKE_WEIGHT;
            }
        }
    }
    let mut scored: Vec<((String, String), f64)> = scores.into_iter().collect();
    scored.sort_by(|((a_id, a_head), a_score), ((b_id, b_head), b_score)| {
        b_score
            .partial_cmp(a_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a_id.cmp(b_id))
            .then_with(|| a_head.cmp(b_head))
    });
    let mut hits = Vec::new();
    for ((node_id, heading), score) in scored.into_iter().take(limit) {
        hits.push(SectionHit {
            node_id: NodeId::parse(&node_id)?,
            heading,
            score,
        });
    }
    Ok(hits)
}

fn search_connection(
    conn: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, IndexError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let tokens = query_tokens(trimmed);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let meaningful_chars = trimmed.chars().filter(|ch| !ch.is_whitespace()).count();
    let mut scores: BTreeMap<String, f64> = BTreeMap::new();

    if meaningful_chars >= 3 {
        if let Some(expression) = word_match_expression(&tokens) {
            collect_fts_scores(
                conn,
                "nodes_fts_word",
                &expression,
                WORD_WEIGHT,
                &mut scores,
            )?;
        }
        if let Some(expression) = trigram_match_expression(&tokens) {
            collect_fts_scores(
                conn,
                "nodes_fts_trigram",
                &expression,
                TRIGRAM_WEIGHT,
                &mut scores,
            )?;
        }
    } else {
        if let Some(expression) = word_match_expression(&tokens) {
            collect_fts_scores(
                conn,
                "nodes_fts_word",
                &expression,
                WORD_WEIGHT,
                &mut scores,
            )?;
        }
        let needle = tokens.concat();
        let like_hits = like_search(conn, &needle)?;
        for node_id in like_hits {
            *scores.entry(node_id).or_insert(0.0) += LIKE_WEIGHT;
        }
    }

    if scores.is_empty() {
        return Ok(Vec::new());
    }

    let visible = visible_node_ids(conn)?;
    let mut direct: Vec<(String, f64)> = scores
        .into_iter()
        .filter(|(node_id, _)| visible.contains(node_id))
        .collect();
    if direct.is_empty() {
        return Ok(Vec::new());
    }
    direct.sort_by(|(a_id, a_score), (b_id, b_score)| {
        b_score
            .partial_cmp(a_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a_id.cmp(b_id))
    });

    let mut best_scores: BTreeMap<String, (f64, bool)> = BTreeMap::new();
    for (node_id, score) in &direct {
        best_scores.insert(node_id.clone(), (*score, false));
    }

    let seeds: Vec<(String, f64)> = direct
        .iter()
        .take(DIRECT_SEEDS.min(limit.max(1)))
        .cloned()
        .collect();
    let mut edge_stmt = conn.prepare(
        "SELECT DISTINCT CASE WHEN from_id = ?1 THEN to_id ELSE from_id END AS neighbor_id
         FROM edges
         WHERE (from_id = ?1 AND rel IN ('depends_on', 'contradicts'))
            OR (to_id = ?1 AND rel IN ('depends_on', 'contradicts'))",
    )?;
    for (seed_id, seed_score) in &seeds {
        let neighbors = edge_stmt
            .query_map(params![seed_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        for neighbor_id in neighbors {
            if !visible.contains(&neighbor_id) || best_scores.contains_key(&neighbor_id) {
                continue;
            }
            let expanded_score = seed_score * GRAPH_EXPANSION_FACTOR;
            best_scores
                .entry(neighbor_id)
                .and_modify(|(score, expanded)| {
                    if expanded_score > *score {
                        *score = expanded_score;
                    }
                    *expanded = true;
                })
                .or_insert((expanded_score, true));
        }
    }

    let mut summary_stmt = conn.prepare(
        "SELECT title, summary FROM nodes
         WHERE id = ?1 AND status NOT IN ('superseded', 'archived')",
    )?;
    let mut hits = Vec::with_capacity(best_scores.len());
    for (node_id, (score, expanded)) in best_scores {
        let node = match summary_stmt.query_row(params![node_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            Ok((title, summary)) => Some((title, summary)),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => return Err(IndexError::Sqlite(error)),
        };
        let Some((title, summary)) = node else {
            continue;
        };
        let parsed_id = NodeId::parse(&node_id)?;
        hits.push(SearchHit {
            node_id: parsed_id,
            title,
            summary,
            score,
            expanded,
        });
    }
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    hits.truncate(limit);
    Ok(hits)
}

pub fn search_readonly(
    db_path: &Path,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, IndexError> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure_connection(&conn)?;
    search_connection(&conn, query, limit)
}

pub fn search_nodes_readonly(
    nodes: &BTreeMap<NodeId, KnowledgeNode>,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, IndexError> {
    let mut conn = Connection::open_in_memory()?;
    initialize_connection(&conn)?;
    {
        let tx = conn.transaction()?;
        for node in nodes.values() {
            index_node(&tx, node)?;
        }
        tx.commit()?;
    }
    search_connection(&conn, query, limit)
}

pub fn sync(vault: &Vault) -> Result<SyncReport, IndexError> {
    let mut index = SearchIndex::open(vault.root())?;
    index.sync(vault)
}

pub fn search(vault: &Vault, query: &str, limit: usize) -> Result<Vec<SearchHit>, IndexError> {
    let index = SearchIndex::open(vault.root())?;
    index.search(query, limit)
}

pub fn rebuild(vault: &Vault) -> Result<SyncReport, IndexError> {
    let db_path = index_db_path(vault.root());
    remove_database_files(&db_path)?;
    sync(vault)
}

fn remove_database_files(db_path: &Path) -> Result<(), IndexError> {
    let path_string = db_path.to_string_lossy().into_owned();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = PathBuf::from(format!("{path_string}{suffix}"));
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&path, error)),
        }
    }
    Ok(())
}

fn configure_connection(conn: &Connection) -> Result<(), IndexError> {
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(())
}

fn is_busy_error(error: &IndexError) -> bool {
    matches!(
        error,
        IndexError::Sqlite(rusqlite::Error::SqliteFailure(err, _))
            if matches!(
                err.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

fn open_and_validate(db_path: &Path) -> Result<Connection, IndexError> {
    let conn = Connection::open(db_path)?;
    configure_connection(&conn)?;
    verify_connection(&conn)?;
    initialize_connection(&conn)?;
    Ok(conn)
}

fn verify_connection(conn: &Connection) -> Result<(), IndexError> {
    let check: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(IndexError::Corrupt(format!("quick_check returned {check}")));
    }
    Ok(())
}

fn initialize_connection(conn: &Connection) -> Result<(), IndexError> {
    let existing: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'files'",
        [],
        |row| row.get(0),
    )?;
    if existing > 0 {
        let section_tables: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND name IN ('sections', 'sections_fts')",
            [],
            |row| row.get(0),
        )?;
        if section_tables != 2 {
            return Err(IndexError::Corrupt(
                "index schema predates section tables".to_owned(),
            ));
        }
    }
    conn.execute_batch(SCHEMA_SQL)?;
    let table_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table'
           AND name IN (
               'files', 'nodes', 'edges', 'nodes_fts_word', 'nodes_fts_trigram',
               'sections', 'sections_fts'
           )",
        [],
        |row| row.get(0),
    )?;
    if table_count != 7 {
        return Err(IndexError::Corrupt(format!(
            "expected 7 index tables, found {table_count}"
        )));
    }
    Ok(())
}

fn collect_fts_scores(
    conn: &Connection,
    table: &str,
    expression: &str,
    weight: f64,
    scores: &mut BTreeMap<String, f64>,
) -> Result<(), IndexError> {
    let sql = format!(
        "SELECT node_id, bm25({table}, 0.0, 4.0, 2.0, 2.0, 1.0)
         FROM {table}
         WHERE {table} MATCH ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![expression], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
    })?;
    for row in rows {
        let (node_id, bm25) = row?;
        let base_score = (-bm25).max(f64::EPSILON);
        *scores.entry(node_id).or_insert(0.0) += base_score * weight;
    }
    Ok(())
}

fn like_search(conn: &Connection, needle: &str) -> Result<Vec<String>, IndexError> {
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    let escaped = escape_like(&needle.to_lowercase());
    let pattern = format!("%{escaped}%");
    let mut stmt = conn.prepare(
        "SELECT node_id FROM nodes_fts_word
         WHERE lower(title) LIKE ?1 ESCAPE '!'
            OR lower(summary) LIKE ?1 ESCAPE '!'
            OR lower(entities) LIKE ?1 ESCAPE '!'
            OR lower(body) LIKE ?1 ESCAPE '!'",
    )?;
    let rows = stmt
        .query_map(params![pattern], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '!' => escaped.push_str("!!"),
            '%' => escaped.push_str("!%"),
            '_' => escaped.push_str("!_"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn query_tokens(query: &str) -> Vec<String> {
    query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(feature = "kiwi")]
pub(crate) fn kiwi_content_tokens(text: &str) -> Vec<String> {
    use std::cell::RefCell;
    struct State {
        attempted: bool,
        kiwi: Option<kiwi_rs::Kiwi>,
    }
    thread_local! {
        static ANALYZER: RefCell<State> = const {
            RefCell::new(State {
                attempted: false,
                kiwi: None,
            })
        };
    }
    ANALYZER.with(|cell| {
        let mut state = cell.borrow_mut();
        if !state.attempted {
            state.attempted = true;
            state.kiwi = kiwi_rs::Kiwi::init().ok();
        }
        let Some(kiwi) = state.kiwi.as_ref() else {
            return Vec::new();
        };
        let Ok(tokens) = kiwi.tokenize(text) else {
            return Vec::new();
        };
        tokens
            .into_iter()
            .filter(|token| {
                token.form.chars().count() >= 2
                    && (token.tag.starts_with('N')
                        || token.tag.starts_with('V')
                        || token.tag.starts_with('M')
                        || token.tag.starts_with('R')
                        || token.tag == "SL"
                        || token.tag == "SH")
            })
            .map(|token| token.form.to_lowercase())
            .collect()
    })
}

pub(crate) fn strip_josa(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    for suffix in JOSA {
        let suffix_chars: Vec<char> = suffix.chars().collect();
        if chars.len() > suffix_chars.len()
            && chars.len() - suffix_chars.len() >= 2
            && chars[chars.len() - suffix_chars.len()..] == suffix_chars[..]
        {
            return chars[..chars.len() - suffix_chars.len()].iter().collect();
        }
    }
    token.to_owned()
}

fn quote_fts(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

fn token_expression(token: &str) -> String {
    let stripped = strip_josa(token);
    if stripped == token {
        quote_fts(token)
    } else {
        format!("({} OR {})", quote_fts(token), quote_fts(&stripped))
    }
}

fn word_match_expression(tokens: &[String]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .iter()
            .map(|token| token_expression(token))
            .collect::<Vec<_>>()
            .join(" AND "),
    )
}

fn trigram_match_expression(tokens: &[String]) -> Option<String> {
    let stripped: Vec<String> = tokens
        .iter()
        .map(|token| strip_josa(token))
        .filter(|token| !token.is_empty())
        .collect();
    if stripped.is_empty() {
        return None;
    }
    let mut phrases = BTreeSet::new();
    let full: String = stripped.concat();
    if full.chars().count() >= 3 {
        phrases.insert(full);
    }
    for token in &stripped {
        if token.chars().count() >= 3 {
            phrases.insert(token.clone());
        }
    }
    if phrases.is_empty() {
        return None;
    }
    Some(
        phrases
            .into_iter()
            .map(|phrase| quote_fts(&compact_text(&phrase)))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

fn compact_text(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(|ch| ch.to_lowercase())
        .collect()
}

struct DiskNode {
    rel_path: String,
    sha256: String,
    path: PathBuf,
    bytes: Vec<u8>,
}

fn scan_disk_nodes(root: &Path) -> Result<BTreeMap<String, DiskNode>, IndexError> {
    let directory = root.join("nodes");
    let mut files = BTreeMap::new();
    if !directory.exists() {
        return Ok(files);
    }
    let entries = fs::read_dir(&directory)
        .map_err(|error| io_error(&directory, error))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io_error(&directory, error))?;
    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
            return Err(IndexError::Parse {
                path: path.clone(),
                message: "filename is not valid UTF-8".to_owned(),
            });
        };
        let bytes = fs::read(&path).map_err(|error| io_error(&path, error))?;
        let sha256 = sha256_hex(&bytes);
        let rel_path = format!("nodes/{file_name}");
        files.insert(
            rel_path.clone(),
            DiskNode {
                rel_path,
                sha256,
                path,
                bytes,
            },
        );
    }
    Ok(files)
}

fn node_id_from_rel_path(rel_path: &str) -> Result<NodeId, IndexError> {
    let file_name = rel_path.strip_prefix("nodes/").unwrap_or(rel_path);
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|value| value.to_str())
        .ok_or_else(|| IndexError::Parse {
            path: PathBuf::from(rel_path),
            message: "node filename has no UTF-8 stem".to_owned(),
        })?;
    Ok(NodeId::parse(stem)?)
}

fn load_indexed_files(conn: &Connection) -> Result<BTreeMap<String, String>, IndexError> {
    let mut stmt = conn.prepare("SELECT rel_path, sha256 FROM files WHERE kind = 'node'")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut files = BTreeMap::new();
    for row in rows {
        let (rel_path, sha256) = row?;
        files.insert(rel_path, sha256);
    }
    Ok(files)
}

fn parse_disk_node(file: &DiskNode) -> Result<KnowledgeNode, IndexError> {
    let text = std::str::from_utf8(&file.bytes).map_err(|error| IndexError::Parse {
        path: file.path.clone(),
        message: format!("node file is not valid UTF-8: {error}"),
    })?;
    let node = parse_node_document(text).map_err(|message| IndexError::Parse {
        path: file.path.clone(),
        message,
    })?;
    let expected_id = node_id_from_rel_path(&file.rel_path)?;
    if node.id != expected_id {
        return Err(IndexError::Parse {
            path: file.path.clone(),
            message: format!(
                "frontmatter id {} does not match filename id {expected_id}",
                node.id
            ),
        });
    }
    Ok(node)
}

fn delete_node_data(conn: &Connection, node_id: &str) -> Result<(), IndexError> {
    conn.execute("DELETE FROM edges WHERE from_id = ?1", params![node_id])?;
    conn.execute("DELETE FROM nodes WHERE id = ?1", params![node_id])?;
    conn.execute(
        "DELETE FROM nodes_fts_word WHERE node_id = ?1",
        params![node_id],
    )?;
    conn.execute(
        "DELETE FROM nodes_fts_trigram WHERE node_id = ?1",
        params![node_id],
    )?;
    conn.execute("DELETE FROM sections WHERE node_id = ?1", params![node_id])?;
    conn.execute(
        "DELETE FROM sections_fts WHERE node_id = ?1",
        params![node_id],
    )?;
    Ok(())
}

fn index_node(conn: &Transaction<'_>, node: &KnowledgeNode) -> Result<(), IndexError> {
    let id = node.id.as_str();
    delete_node_data(conn, id)?;

    let (status, superseded_by) = match &node.status {
        NodeStatus::Active => ("active", None),
        NodeStatus::Superseded { by } => ("superseded", Some(by.as_str())),
        NodeStatus::Conflicting { .. } => ("conflicting", None),
        NodeStatus::Archived => ("archived", None),
    };
    let kind = serde_snake(&node.kind)?;
    let confidence = serde_snake(&node.confidence)?;
    let topics_json = serde_json::to_string(&node.topics)
        .map_err(|error| IndexError::Serialize(error.to_string()))?;
    let entities_json = serde_json::to_string(&node.entities)
        .map_err(|error| IndexError::Serialize(error.to_string()))?;

    conn.execute(
        "INSERT INTO nodes (
            id, kind, title, summary, status, superseded_by, confidence, valid_until,
            topics_json, entities_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            id,
            kind,
            node.title,
            node.summary,
            status,
            superseded_by,
            confidence,
            node.valid_until,
            topics_json,
            entities_json,
            node.updated_at as i64,
        ],
    )?;

    for edge in &node.links {
        let rel = serde_snake(&edge.rel)?;
        conn.execute(
            "INSERT OR IGNORE INTO edges (from_id, rel, to_id) VALUES (?1, ?2, ?3)",
            params![id, rel, edge.target.as_str()],
        )?;
    }

    let topics_text = node
        .topics
        .iter()
        .map(|topic| topic.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let entities_text = format!("{} {}", node.entities.join(" "), topics_text);
    conn.execute(
        "INSERT INTO nodes_fts_word (node_id, title, summary, entities, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, node.title, node.summary, entities_text, node.body],
    )?;
    conn.execute(
        "INSERT INTO nodes_fts_trigram (node_id, title, summary, entities, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            compact_text(&node.title),
            compact_text(&node.summary),
            compact_text(&entities_text),
            compact_text(&node.body),
        ],
    )?;
    for (ord, (heading, body)) in markdown_sections(&node.title, &node.body)
        .into_iter()
        .enumerate()
    {
        conn.execute(
            "INSERT INTO sections (node_id, ord, heading, body) VALUES (?1, ?2, ?3, ?4)",
            params![id, ord as i64, heading, body],
        )?;
        conn.execute(
            "INSERT INTO sections_fts (node_id, heading, body) VALUES (?1, ?2, ?3)",
            params![id, compact_text(&heading), compact_text(&body),],
        )?;
    }
    Ok(())
}

fn serde_snake<T: Serialize>(value: &T) -> Result<String, IndexError> {
    let serialized =
        serde_json::to_value(value).map_err(|error| IndexError::Serialize(error.to_string()))?;
    serialized
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| IndexError::Serialize(format!("expected a string, got {serialized}")))
}

#[cfg(test)]
mod tests {
    use super::{SearchIndex, index_db_path};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn legacy_index_without_section_tables_is_rebuilt_on_open() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "cairn-index-migration-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(root.join(".cairn")).expect("create root");
        let db_path = index_db_path(&root);
        let conn = rusqlite::Connection::open(&db_path).expect("open legacy db");
        conn.execute_batch(
            "CREATE TABLE files (rel_path TEXT PRIMARY KEY, sha256 TEXT NOT NULL, kind TEXT NOT NULL);",
        )
        .expect("create legacy table");
        drop(conn);

        let opened = SearchIndex::open(&root).expect("legacy index is rebuilt");
        assert_eq!(opened.node_count().expect("node count"), 0);
        let _ = fs::remove_dir_all(root);
    }
}
