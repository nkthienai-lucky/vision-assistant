use std::fs;
use std::path::PathBuf;

use vision_assistant::adapters::outgoing::artifacts::ArtifactStore;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "vision-assistant-artifacts-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn local_artifact_write_uses_sanitized_key() {
    let dir = TempDir::new();
    let store = ArtifactStore::local(dir.path());

    store.put_local("../bad", b"x").unwrap_err();
    store.put_local("job-1/result.json", b"{}").unwrap();

    assert!(dir.path().join("job-1/result.json").exists());
}

#[test]
fn local_artifact_rejects_absolute_and_empty_keys() {
    let dir = TempDir::new();
    let store = ArtifactStore::local(dir.path());

    assert!(store.put_local("/etc/passwd", b"x").is_err());
    assert!(store.put_local("", b"x").is_err());
    assert!(store.put_local("job-1/../../escape.json", b"x").is_err());
    assert!(!dir.path().parent().unwrap().join("escape.json").exists());
}

#[cfg(unix)]
#[test]
fn symlinked_subdirectory_cannot_escape_the_root() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new();
    let outside = TempDir::new();
    symlink(outside.path(), dir.path().join("escape")).expect("create symlink");
    let store = ArtifactStore::local(dir.path());

    assert!(
        store.put_local("escape/stolen.json", b"x").is_err(),
        "a symlinked segment must not be used as an artifact path"
    );
    assert!(!outside.path().join("stolen.json").exists());
}

#[test]
fn local_artifact_reads_back_written_bytes() {
    let dir = TempDir::new();
    let store = ArtifactStore::local(dir.path());

    store
        .put_local("job-2/result.json", b"{\"ok\":true}")
        .unwrap();

    assert_eq!(
        store.get_local("job-2/result.json").unwrap(),
        b"{\"ok\":true}".to_vec()
    );
    assert!(store.get_local("job-2/missing.json").is_err());
}
