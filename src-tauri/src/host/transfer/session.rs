use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::client::models::{DeviceOs, DeviceType};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareUploadRequest {
    pub files: HashMap<String, FileMetadata>,
    #[serde(default)]
    pub sender_name: Option<String>,
    #[serde(default)]
    pub sender_device_type: Option<DeviceType>,
    #[serde(default)]
    pub sender_os: Option<DeviceOs>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetadata {
    pub id: String,
    pub file_name: String,
    pub size: u64,
    pub file_type: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareUploadResponse {
    pub session_id: String,
    pub files: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ExpectedFile {
    pub token: String,
    pub size: u64,
    pub safe_name: String,
    pub file_type: Option<String>,
    pub temp_path: PathBuf,
    pub final_path: PathBuf,
    pub completed: bool,
}

#[derive(Debug, Clone)]
pub struct ValidatedUpload {
    pub session: Arc<TransferSession>,
    pub temp_path: PathBuf,
    pub final_path: PathBuf,
    pub safe_name: String,
    pub file_type: Option<String>,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct CompletedSessionSummary {
    pub sender_name: String,
    pub sender_fingerprint: Option<String>,
    pub file_count: usize,
    pub first_file_name: String,
    pub total_bytes: u64,
    pub auto_accepted: bool,
}

#[derive(Debug)]
pub struct TransferSession {
    pub canceled: AtomicBool,
    pub summary_emitted: AtomicBool,
    pub sender_fingerprint: Option<String>,
    pub sender_name: String,
    pub auto_accepted: bool,
    pub total_files: usize,
    pub total_bytes: u64,
    pub first_file_name: String,
    pub files: Mutex<HashMap<String, ExpectedFile>>,
}

impl TransferSession {
    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TransferError {
    SessionNotFound,
    SessionCanceled,
    FileNotFound,
    InvalidToken,
    AlreadyCompleted,
}

pub struct SessionStore {
    sessions: Mutex<HashMap<String, Arc<TransferSession>>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn create_session(
        &self,
        dest_dir: &Path,
        req: PrepareUploadRequest,
        sender_fingerprint: Option<String>,
        sender_name: String,
        auto_accepted: bool,
    ) -> PrepareUploadResponse {
        let session_id = Uuid::new_v4().to_string();
        let mut tokens = HashMap::with_capacity(req.files.len());
        let mut expected_files = HashMap::with_capacity(req.files.len());
        let mut reserved_paths = HashSet::new();
        let mut total_bytes = 0u64;
        let mut first_file_name = String::new();

        for (map_key, meta) in req.files {
            let file_id = if meta.id.is_empty() { map_key } else { meta.id };
            let token = Uuid::new_v4().to_string();
            let safe_name = sanitize_filename(&meta.file_name);
            if first_file_name.is_empty() {
                first_file_name = safe_name.clone();
            }
            total_bytes = total_bytes.saturating_add(meta.size);
            let final_path = unique_destination(dest_dir, &safe_name, &reserved_paths);
            reserved_paths.insert(final_path.clone());

            let temp_name = format!(".{}.{}.part", session_id, Uuid::new_v4());
            let temp_path = dest_dir.join(temp_name);

            tokens.insert(file_id.clone(), token.clone());
            expected_files.insert(
                file_id,
                ExpectedFile {
                    token,
                    size: meta.size,
                    safe_name,
                    file_type: meta.file_type,
                    temp_path,
                    final_path,
                    completed: false,
                },
            );
        }

        let total_files = expected_files.len();
        let session = Arc::new(TransferSession {
            canceled: AtomicBool::new(false),
            summary_emitted: AtomicBool::new(false),
            sender_fingerprint: sender_fingerprint.map(|s| s.trim().to_ascii_uppercase()),
            sender_name,
            auto_accepted,
            total_files,
            total_bytes,
            first_file_name,
            files: Mutex::new(expected_files),
        });

        let mut sessions = self.sessions.lock().unwrap();
        sessions.insert(session_id.clone(), session);

        PrepareUploadResponse {
            session_id,
            files: tokens,
        }
    }

    pub fn validate_and_get_file(
        &self,
        session_id: &str,
        file_id: &str,
        token: &str,
        peer_fp: Option<&str>,
    ) -> Result<ValidatedUpload, TransferError> {
        let session = {
            let sessions = self.sessions.lock().unwrap();
            sessions
                .get(session_id)
                .cloned()
                .ok_or(TransferError::SessionNotFound)?
        };

        if let Some(expected_fp) = session.sender_fingerprint.as_deref() {
            let actual_fp = peer_fp.map(|s| s.trim().to_ascii_uppercase());
            if actual_fp.as_deref() != Some(expected_fp) {
                return Err(TransferError::InvalidToken);
            }
        }

        if session.is_canceled() {
            return Err(TransferError::SessionCanceled);
        }

        let files = session.files.lock().unwrap();
        let entry = files.get(file_id).ok_or(TransferError::FileNotFound)?;

        if entry.token != token {
            return Err(TransferError::InvalidToken);
        }
        if entry.completed {
            return Err(TransferError::AlreadyCompleted);
        }

        Ok(ValidatedUpload {
            session: Arc::clone(&session),
            temp_path: entry.temp_path.clone(),
            final_path: entry.final_path.clone(),
            safe_name: entry.safe_name.clone(),
            file_type: entry.file_type.clone(),
            size: entry.size,
        })
    }

    pub fn mark_completed(
        &self,
        session_id: &str,
        file_id: &str,
    ) -> Option<CompletedSessionSummary> {
        let session = {
            let sessions = self.sessions.lock().unwrap();
            sessions.get(session_id).cloned()
        }?;

        let all_done = {
            let mut files = session.files.lock().unwrap();
            if let Some(entry) = files.get_mut(file_id) {
                entry.completed = true;
            }
            files.values().all(|e| e.completed)
        };

        if all_done
            && !session.is_canceled()
            && !session.summary_emitted.swap(true, Ordering::SeqCst)
        {
            Some(CompletedSessionSummary {
                sender_name: session.sender_name.clone(),
                sender_fingerprint: session.sender_fingerprint.clone(),
                file_count: session.total_files,
                first_file_name: session.first_file_name.clone(),
                total_bytes: session.total_bytes,
                auto_accepted: session.auto_accepted,
            })
        } else {
            None
        }
    }

    pub fn cancel_session(&self, session_id: &str, peer_fp: Option<&str>) -> bool {
        let session = {
            let sessions = self.sessions.lock().unwrap();
            sessions.get(session_id).cloned()
        };

        let Some(session) = session else {
            return false;
        };

        if let Some(expected_fp) = session.sender_fingerprint.as_deref() {
            let actual_fp = peer_fp.map(|s| s.trim().to_ascii_uppercase());
            if actual_fp.as_deref() != Some(expected_fp) {
                return false;
            }
        }

        session.canceled.store(true, Ordering::SeqCst);

        let files = session.files.lock().unwrap();
        for entry in files.values() {
            if !entry.completed && entry.temp_path.exists() {
                let _ = fs::remove_file(&entry.temp_path);
            }
        }

        true
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    // Take only the last path component regardless of `/` or `\` separators.
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();

    let cleaned: String = base
        .chars()
        .filter(|c| {
            !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()
        })
        .collect();

    let trimmed = cleaned.trim_matches('.').trim();
    if trimmed.is_empty() {
        "unnamed_file".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn unique_destination(dir: &Path, file_name: &str, reserved: &HashSet<PathBuf>) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() && !reserved.contains(&candidate) {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());

    let mut counter = 1u32;
    loop {
        let numbered = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({counter}).{e}"),
            _ => format!("{stem} ({counter})"),
        };
        let next = dir.join(numbered);
        if !next.exists() && !reserved.contains(&next) {
            return next;
        }
        counter += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[test]
    fn sanitizes_traversal_and_invalid_chars() {
        assert_eq!(
            sanitize_filename("../../evil\\path/file:name?.txt"),
            "filename.txt"
        );
        assert_eq!(sanitize_filename(".."), "unnamed_file");
        assert_eq!(sanitize_filename("   "), "unnamed_file");
        assert_eq!(sanitize_filename("photo.png"), "photo.png");
    }

    #[test]
    fn validates_tokens_and_cleans_part_files_on_cancel() {
        let temp_dir = std::env::temp_dir().join(format!("twinlink_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp_dir).unwrap();

        let store = SessionStore::new();
        let mut files = HashMap::new();
        files.insert(
            "f1".to_string(),
            FileMetadata {
                id: "f1".to_string(),
                file_name: "hello.txt".to_string(),
                size: 5,
                file_type: Some("text/plain".to_string()),
            },
        );

        let res = store.create_session(
            &temp_dir,
            PrepareUploadRequest {
                files,
                sender_name: Some("Tester".to_string()),
                sender_device_type: Some(DeviceType::Desktop),
                sender_os: Some(DeviceOs::Windows),
            },
            Some("AABB".to_string()),
            "Tester".to_string(),
            true,
        );
        let token = res.files.get("f1").unwrap();

        assert_eq!(
            store
                .validate_and_get_file(&res.session_id, "f1", "wrong-token", Some("AABB"))
                .unwrap_err(),
            TransferError::InvalidToken
        );
        assert_eq!(
            store
                .validate_and_get_file(&res.session_id, "f1", token, Some("DEAD"))
                .unwrap_err(),
            TransferError::InvalidToken
        );

        let validated = store
            .validate_and_get_file(&res.session_id, "f1", token, Some("AABB"))
            .unwrap();
        assert_eq!(validated.size, 5);
        assert_eq!(validated.safe_name, "hello.txt");
        assert_eq!(validated.file_type.as_deref(), Some("text/plain"));
        assert_eq!(validated.final_path, temp_dir.join("hello.txt"));

        let mut f = File::create(&validated.temp_path).unwrap();
        f.write_all(b"part").unwrap();
        drop(f);
        assert!(validated.temp_path.exists());

        assert!(!store.cancel_session(&res.session_id, Some("DEAD")));
        assert!(store.cancel_session(&res.session_id, Some("AABB")));
        assert!(!validated.temp_path.exists());
        assert_eq!(
            store
                .validate_and_get_file(&res.session_id, "f1", token, Some("AABB"))
                .unwrap_err(),
            TransferError::SessionCanceled
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
