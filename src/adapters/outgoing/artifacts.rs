//! Local artifact store for job results.
//!
//! Object keys are caller-visible but never trusted: keys are rejected unless
//! every segment is a plain name. This keeps traversal and absolute paths from
//! escaping the configured root.

use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ArtifactError {
    #[error("invalid artifact key: {0}")]
    InvalidKey(String),
    #[error("artifact not found: {0}")]
    NotFound(String),
    #[error("artifact io error: {0}")]
    Io(String),
}

#[derive(Debug, Clone)]
pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    pub fn local(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    fn resolve(&self, key: &str) -> Result<PathBuf, ArtifactError> {
        let candidate = Path::new(key);
        let valid = !key.is_empty()
            && !key.starts_with('/')
            && candidate.components().all(|component| {
                matches!(component, Component::Normal(_))
                    && !matches!(
                        component,
                        Component::ParentDir | Component::CurDir | Component::RootDir
                    )
            });
        if !valid {
            return Err(ArtifactError::InvalidKey(key.to_owned()));
        }
        Ok(self.root.join(candidate))
    }

    pub fn put_local(&self, key: &str, bytes: &[u8]) -> Result<(), ArtifactError> {
        let path = self.resolve(key)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| ArtifactError::Io(error.to_string()))?;
        }
        std::fs::write(&path, bytes).map_err(|error| ArtifactError::Io(error.to_string()))
    }

    pub fn get_local(&self, key: &str) -> Result<Vec<u8>, ArtifactError> {
        let path = self.resolve(key)?;
        match std::fs::read(&path) {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(ArtifactError::NotFound(key.to_owned()))
            }
            Err(error) => Err(ArtifactError::Io(error.to_string())),
        }
    }
}
