use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Commands sent to a runner process over stdin (one JSON object per line).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum RunnerCommand {
    Load {
        id: String,
    },
    Generate {
        id: String,
        job_id: String,
        spec: Value,
        output_dir: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        input_image_path: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        input_image_paths: Vec<String>,
    },
    Shutdown,
}

impl RunnerCommand {
    pub fn to_line(&self) -> serde_json::Result<String> {
        let mut line = serde_json::to_string(self)?;
        line.push('\n');
        Ok(line)
    }
}

/// Events emitted by a runner process on stdout (one JSON object per line).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerEvent {
    LoadProgress {
        part: String,
        loaded: u64,
        total: u64,
    },
    Ready,
    Progress {
        job_id: String,
        stage: String,
        #[serde(default)]
        step: u32,
        #[serde(default)]
        total_steps: u32,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        fraction: Option<f32>,
    },
    Result {
        job_id: String,
        ok: bool,
        #[serde(default)]
        artifact: Option<RunnerArtifact>,
        #[serde(default)]
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerArtifact {
    pub file: String,
    #[serde(default = "default_mime")]
    pub mime: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub duration_s: Option<f64>,
}

fn default_mime() -> String {
    "application/octet-stream".to_string()
}

/// Outcome of a generation, validated by the server before it becomes an artifact.
#[derive(Debug, Clone)]
pub enum RunnerOutcome {
    Artifact {
        file: String,
        mime_type: String,
        width: u32,
        height: u32,
        duration_s: f64,
        bytes: u64,
    },
    Error(String),
}
