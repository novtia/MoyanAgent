//! On-disk storage with in-memory session cache and transparent legacy v1 support.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::schema::{SessionLogDocument, SessionLogEntry};

/// Maximum number of active session documents kept hot in memory.
const MAX_CACHED_SESSIONS: usize = 16;

/// Parsed on-disk session log (either v2 structured document or legacy v1 array).
pub enum LoadedSessionLog {
    V2(SessionLogDocument),
    LegacyV1(Vec<SessionLogEntry>),
    Empty,
}

/// Manages per-session log files under `logs_dir` with an in-memory cache so
/// appending an event never re-reads the file from disk.
pub struct SessionLogStore {
    logs_dir: PathBuf,
    cache: HashMap<String, SessionLogDocument>,
    access_order: Vec<String>,
}

impl SessionLogStore {
    pub fn new(logs_dir: PathBuf) -> Self {
        Self {
            logs_dir,
            cache: HashMap::new(),
            access_order: Vec::new(),
        }
    }

    pub fn path_for(&self, session_id: &str) -> PathBuf {
        self.logs_dir.join(format!("{session_id}.json"))
    }

    /// Load a session log for reading (returns cached v2 doc when hot, or
    /// parses v2 / legacy v1 from disk).
    pub fn load_for_read(&self, session_id: &str) -> LoadedSessionLog {
        if let Some(doc) = self.cache.get(session_id) {
            return LoadedSessionLog::V2(doc.clone());
        }
        read_from_disk(&self.path_for(session_id))
    }

    /// Get or initialize a mutable v2 document in the cache. If the on-disk file
    /// is legacy v1, it is automatically upgraded into a deduplicated v2 document.
    pub fn get_or_load_mut(
        &mut self,
        session_id: &str,
        now_iso: &str,
        upgrade_legacy: impl FnOnce(&str, Vec<SessionLogEntry>, &str) -> SessionLogDocument,
    ) -> &mut SessionLogDocument {
        if !self.cache.contains_key(session_id) {
            let doc = match read_from_disk(&self.path_for(session_id)) {
                LoadedSessionLog::V2(doc) => doc,
                LoadedSessionLog::LegacyV1(entries) => {
                    upgrade_legacy(session_id, entries, now_iso)
                }
                LoadedSessionLog::Empty => {
                    SessionLogDocument::new(session_id.to_string(), now_iso.to_string())
                }
            };
            self.insert_cache(session_id.to_string(), doc);
        } else {
            self.touch(session_id);
        }
        self.cache.get_mut(session_id).expect("session just cached")
    }

    /// Persist the cached document for `session_id` atomically to disk.
    pub fn flush(&self, session_id: &str) -> std::io::Result<()> {
        let Some(doc) = self.cache.get(session_id) else {
            return Ok(());
        };
        if doc.rounds.is_empty() && doc.config.is_none() {
            let path = self.path_for(session_id);
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            return Ok(());
        }
        fs::create_dir_all(&self.logs_dir)?;
        write_atomic(&self.path_for(session_id), doc)
    }

    /// Remove a session from cache and delete its on-disk log file.
    pub fn delete(&mut self, session_id: &str) -> std::io::Result<()> {
        self.evict(session_id);
        let path = self.path_for(session_id);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    /// Remove a session from cache without deleting its file.
    pub fn evict(&mut self, session_id: &str) {
        self.cache.remove(session_id);
        self.access_order.retain(|id| id != session_id);
    }

    fn insert_cache(&mut self, session_id: String, doc: SessionLogDocument) {
        if self.cache.len() >= MAX_CACHED_SESSIONS && !self.cache.contains_key(&session_id) {
            if let Some(oldest) = self.access_order.first().cloned() {
                self.evict(&oldest);
            }
        }
        self.touch(&session_id);
        self.cache.insert(session_id, doc);
    }

    fn touch(&mut self, session_id: &str) {
        self.access_order.retain(|id| id != session_id);
        self.access_order.push(session_id.to_string());
    }
}

fn read_from_disk(path: &Path) -> LoadedSessionLog {
    let Ok(raw) = fs::read_to_string(path) else {
        return LoadedSessionLog::Empty;
    };
    let trimmed = raw.trim_start();
    if trimmed.is_empty() {
        return LoadedSessionLog::Empty;
    }
    if trimmed.starts_with('{') {
        if let Ok(doc) = serde_json::from_str::<SessionLogDocument>(trimmed) {
            return LoadedSessionLog::V2(doc);
        }
    }
    if trimmed.starts_with('[') {
        if let Ok(entries) = serde_json::from_str::<Vec<SessionLogEntry>>(trimmed) {
            return LoadedSessionLog::LegacyV1(entries);
        }
    }
    LoadedSessionLog::Empty
}

fn write_atomic(path: &Path, doc: &SessionLogDocument) -> std::io::Result<()> {
    let serialized = serde_json::to_string_pretty(doc)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serialized)?;
    fs::rename(tmp, path)?;
    Ok(())
}
