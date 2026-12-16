pub mod protocol;

pub use protocol::{RunnerArtifact, RunnerCommand, RunnerEvent, RunnerOutcome};

use std::path::{Component, Path};

/// A runner artifact must be a bare filename inside the job's output directory.
pub fn validate_basename(file: &str) -> bool {
    if file.is_empty() || file == "." || file == ".." {
        return false;
    }
    if file.contains('/') || file.contains('\\') {
        return false;
    }
    let mut components = Path::new(file).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_filenames_only() {
        assert!(validate_basename("out.png"));
        assert!(validate_basename("a-b_c.1.mp4"));
        assert!(!validate_basename(""));
        assert!(!validate_basename("."));
        assert!(!validate_basename(".."));
        assert!(!validate_basename("../evil.png"));
        assert!(!validate_basename("dir/out.png"));
        assert!(!validate_basename("dir\\out.png"));
        assert!(!validate_basename("/etc/passwd"));
    }
}
