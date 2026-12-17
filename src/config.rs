use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub data_dir: PathBuf,
    pub max_queue: usize,
    pub max_upload_mb: usize,
    pub memory_budget_gb: f64,
    pub auth_token: Option<String>,
    pub idle_unload_secs: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7564".to_string(),
            data_dir: PathBuf::from("./data"),
            max_queue: 16,
            max_upload_mb: 16,
            memory_budget_gb: 60.0,
            auth_token: None,
            idle_unload_secs: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct ParamSpec {
    pub min: f64,
    pub max: f64,
    pub default: f64,
    #[serde(default)]
    pub step: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct ModelConfig {
    pub label: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub modes: Vec<String>,
    #[serde(default)]
    pub default_for: Vec<String>,
    #[serde(default)]
    pub max_input_images: Option<usize>,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub params: BTreeMap<String, ParamSpec>,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub runner: Vec<String>,
    #[serde(default)]
    pub checkpoint: Option<String>,
    #[serde(default)]
    pub quant: Option<String>,
    #[serde(default)]
    pub lora: Option<String>,
    #[serde(default)]
    pub estimated_gb: f64,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub models: BTreeMap<String, ModelConfig>,
}

impl Config {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("parsing config {}", path.display()))
    }

    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Reject exposing the server on a non-loopback address without a token.
    pub fn validate_bind_auth(&self) -> Result<()> {
        if bind_is_loopback(&self.server.bind) || auth_token_is_set(&self.server) {
            return Ok(());
        }
        bail!(
            "server.bind {:?} is not a loopback address; set [server].auth_token before exposing localdiff beyond localhost",
            self.server.bind
        );
    }

    /// Validate per-model defaults and reference limits from config.
    pub fn validate_models(&self) -> Result<()> {
        let mut defaults: BTreeMap<&str, &str> = BTreeMap::new();
        for (key, model) in &self.models {
            if let Some(0) = model.max_input_images {
                bail!("model {key} max_input_images must be at least 1");
            }
            if let Some(max) = model.max_input_images
                && u32::try_from(max).is_err()
            {
                bail!("model {key} max_input_images must be at most {}", u32::MAX);
            }
            for mode in &model.default_for {
                if !model.modes.iter().any(|supported| supported == mode) {
                    bail!(
                        "model {key} default_for includes mode {mode:?}, but the model only supports {:?}",
                        model.modes
                    );
                }
                if let Some(existing) = defaults.insert(mode.as_str(), key.as_str()) {
                    bail!("duplicate default model for mode {mode}: {existing} and {key}");
                }
            }
        }
        Ok(())
    }

    /// Pick the configured default for a mode, falling back to the first supporting model.
    pub fn default_model_key(&self, mode: &str) -> Option<&str> {
        self.models
            .iter()
            .find(|(_, model)| {
                model.default_for.iter().any(|candidate| candidate == mode)
                    && model.modes.iter().any(|candidate| candidate == mode)
            })
            .or_else(|| {
                self.models
                    .iter()
                    .find(|(_, model)| model.modes.iter().any(|candidate| candidate == mode))
            })
            .map(|(key, _)| key.as_str())
    }
}

fn bind_is_loopback(bind: &str) -> bool {
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return addr.ip().is_loopback();
    }
    let host = if let Some(rest) = bind.strip_prefix('[') {
        rest.split_once(']').map(|(host, _)| host).unwrap_or(bind)
    } else {
        bind.rsplit_once(':').map(|(host, _)| host).unwrap_or(bind)
    };
    host.eq_ignore_ascii_case("localhost")
}

fn auth_token_is_set(server: &ServerConfig) -> bool {
    server
        .auth_token
        .as_deref()
        .is_some_and(|token| !token.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_design() {
        let cfg = Config::default();
        assert_eq!(cfg.server.bind, "127.0.0.1:7564");
        assert_eq!(cfg.server.data_dir, PathBuf::from("./data"));
        assert_eq!(cfg.server.max_queue, 16);
        assert_eq!(cfg.server.max_upload_mb, 16);
        assert_eq!(cfg.server.memory_budget_gb, 60.0);
        assert_eq!(cfg.server.auth_token, None);
        assert_eq!(cfg.server.idle_unload_secs, 0);
        assert!(cfg.models.is_empty());
    }

    #[test]
    fn empty_document_uses_defaults() {
        let cfg = Config::from_toml("").unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn partial_server_config_keeps_other_defaults() {
        let cfg = Config::from_toml("[server]\nbind = \"127.0.0.1:9999\"\n").unwrap();
        assert_eq!(cfg.server.bind, "127.0.0.1:9999");
        assert_eq!(cfg.server.max_queue, 16);
        assert_eq!(cfg.server.memory_budget_gb, 60.0);
    }

    #[test]
    fn parses_repo_localdiff_config() {
        let cfg = Config::from_toml(include_str!("../config/localdiff.toml")).unwrap();
        assert_eq!(cfg.server.bind, "127.0.0.1:7564");
        assert_eq!(cfg.models.len(), 7);
        cfg.validate_models().expect("repo config models are valid");

        let qwen = &cfg.models["qwen-image-2.1-turbo"];
        assert_eq!(qwen.label, "Qwen-Image 2.1 Turbo");
        assert_eq!(qwen.modes, vec!["image", "edit"]);
        assert_eq!(qwen.default_for, vec!["image", "edit"]);
        assert_eq!(qwen.max_input_images, None);
        assert_eq!(qwen.runner, vec!["uv", "run", "workers/qwen_image.py"]);
        let steps = &qwen.params["steps"];
        assert_eq!(steps.default, 2.0);
        assert_eq!(steps.min, 1.0);
        assert_eq!(steps.max, 50.0);
        assert_eq!(steps.step, None);
        let cfg_param = &qwen.params["cfg"];
        assert_eq!(cfg_param.default, 4.0);
        assert_eq!(cfg_param.min, 0.0);
        let width = &qwen.params["width"];
        assert_eq!(width.default, 512.0);
        assert_eq!(width.min, 256.0);
        assert_eq!(width.max, 2048.0);
        assert_eq!(width.step, Some(32.0));
        assert_eq!(qwen.params["height"].step, Some(32.0));
        assert_eq!(qwen.params["lora_scale"].max, 2.0);
        assert_eq!(qwen.estimated_gb, 22.5);

        let bonsai = &cfg.models["bonsai-image-4b"];
        assert_eq!(bonsai.label, "Bonsai Image 4B");
        assert_eq!(bonsai.modes, vec!["image"]);
        assert_eq!(bonsai.family, "bonsai");
        assert_eq!(
            bonsai.runner,
            vec![
                "uv",
                "run",
                "--project",
                "workers/bonsai-env",
                "python",
                "-u",
                "workers/bonsai.py"
            ]
        );
        assert_eq!(
            bonsai.checkpoint.as_deref(),
            Some("prism-ml/bonsai-image-ternary-4B-mlx-2bit")
        );
        assert!(bonsai.default_for.is_empty());
        assert_eq!(bonsai.max_input_images, None);
        assert_eq!(bonsai.estimated_gb, 4.0);
        assert_eq!(bonsai.params["width"].default, 1024.0);
        assert_eq!(bonsai.params["width"].min, 256.0);
        assert_eq!(bonsai.params["width"].max, 2048.0);
        assert_eq!(bonsai.params["width"].step, Some(32.0));
        assert_eq!(bonsai.params["height"].default, 1024.0);
        assert_eq!(bonsai.params["height"].step, Some(32.0));
        assert_eq!(bonsai.params["seed"].default, 0.0);
        assert_eq!(bonsai.params["seed"].max, 4294967295.0);
        assert!(!bonsai.params.contains_key("steps"));
        assert!(!bonsai.params.contains_key("cfg"));

        let flux3 = &cfg.models["flux-3-image-klein"];
        assert_eq!(flux3.label, "FLUX.3 Klein");
        assert_eq!(flux3.modes, vec!["image", "edit"]);
        assert_eq!(flux3.family, "flux3");
        assert_eq!(flux3.runner, vec!["uv", "run", "workers/flux3.py"]);
        assert_eq!(
            flux3.checkpoint.as_deref(),
            Some("unsloth/flux-3-image-klein-GGUF")
        );
        assert_eq!(flux3.quant.as_deref(), Some("UD-Q4_K_XL"));
        assert!(flux3.default_for.is_empty());
        assert_eq!(flux3.max_input_images, Some(10));
        assert_eq!(flux3.estimated_gb, 32.0);
        assert_eq!(flux3.params["width"].default, 1024.0);
        assert_eq!(flux3.params["width"].min, 256.0);
        assert_eq!(flux3.params["width"].max, 2048.0);
        assert_eq!(flux3.params["width"].step, Some(32.0));
        assert_eq!(flux3.params["height"].default, 1024.0);
        assert_eq!(flux3.params["height"].step, Some(32.0));
        assert_eq!(flux3.params["seed"].max, 4294967295.0);
        assert!(!flux3.params.contains_key("steps"));
        assert!(!flux3.params.contains_key("cfg"));

        let dreamlite = &cfg.models["dreamlite-mobile"];
        assert_eq!(dreamlite.label, "DreamLite Mobile");
        assert_eq!(dreamlite.modes, vec!["image", "edit"]);
        assert_eq!(dreamlite.family, "dreamlite");
        assert_eq!(
            dreamlite.runner,
            vec![
                "uv",
                "run",
                "--project",
                "workers/dreamlite-env",
                "python",
                "-u",
                "workers/dreamlite.py"
            ]
        );
        assert_eq!(
            dreamlite.checkpoint.as_deref(),
            Some("carlofkl/DreamLite-mobile")
        );
        assert!(dreamlite.default_for.is_empty());
        assert_eq!(dreamlite.max_input_images, Some(1));
        assert_eq!(dreamlite.estimated_gb, 5.1);
        assert_eq!(dreamlite.params["width"].default, 1024.0);
        assert_eq!(dreamlite.params["width"].step, Some(32.0));
        assert_eq!(dreamlite.params["height"].default, 1024.0);
        assert_eq!(dreamlite.params["seed"].max, 4294967295.0);
        assert_eq!(dreamlite.params["steps"].default, 4.0);
        assert_eq!(dreamlite.params["steps"].min, 4.0);
        assert_eq!(dreamlite.params["steps"].max, 8.0);
        assert!(!dreamlite.params.contains_key("cfg"));

        let wan = &cfg.models["wan-2.1-1.3b"];
        assert_eq!(wan.label, "Wan 2.1");
        assert_eq!(wan.modes, vec!["video"]);
        assert_eq!(wan.runner, vec!["uv", "run", "workers/wan.py"]);
        assert_eq!(wan.params["steps"].default, 30.0);
        assert_eq!(wan.params["steps"].max, 50.0);
        assert_eq!(wan.params["frames"].default, 81.0);
        assert_eq!(wan.params["frames"].step, Some(16.0));
        assert_eq!(wan.params["width"].default, 832.0);
        assert_eq!(wan.params["width"].step, Some(16.0));
        assert_eq!(wan.params["height"].default, 480.0);
        assert_eq!(wan.params["cfg"].default, 5.0);
        assert_eq!(wan.estimated_gb, 29.0);

        let ace = &cfg.models["ace-step-1.5-xl-turbo"];
        assert_eq!(ace.label, "ACE-Step 1.5 XL Turbo");
        assert_eq!(ace.modes, vec!["audio"]);
        assert_eq!(ace.runner, vec!["uv", "run", "workers/ace_step.py"]);
        assert_eq!(
            ace.checkpoint.as_deref(),
            Some("ACE-Music/acestep-v15-xl-turbo-diffusers")
        );
        assert_eq!(ace.params["steps"].default, 8.0);
        assert_eq!(ace.params["steps"].min, 1.0);
        assert_eq!(ace.params["steps"].max, 20.0);
        assert_eq!(ace.params["duration_s"].default, 120.0);
        assert_eq!(ace.params["duration_s"].min, 10.0);
        assert_eq!(ace.params["duration_s"].max, 240.0);
        assert_eq!(ace.params["seed"].max, 4294967295.0);
        assert_eq!(ace.estimated_gb, 11.0);

        let kandinsky = &cfg.models["kandinsky-imagesr-2.0"];
        assert_eq!(kandinsky.label, "Kandinsky ImageSR");
        assert_eq!(kandinsky.modes, vec!["upscale"]);
        assert_eq!(kandinsky.runner, vec!["uv", "run", "workers/kandinsky.py"]);
        assert_eq!(
            kandinsky.checkpoint.as_deref(),
            Some("kandinskylab/Kandinsky-ImageSR-2.0-GGUF")
        );
        assert_eq!(kandinsky.quant.as_deref(), Some("Q8_0"));
        assert_eq!(kandinsky.params["upscale_factor"].default, 2.0);
        assert_eq!(kandinsky.params["upscale_factor"].min, 1.0);
        assert_eq!(kandinsky.params["upscale_factor"].max, 4.0);
        assert_eq!(kandinsky.params["upscale_factor"].step, Some(1.0));
        assert_eq!(kandinsky.params["creativity"].default, 4.0);
        assert_eq!(kandinsky.params["creativity"].min, 0.0);
        assert_eq!(kandinsky.params["creativity"].max, 8.0);
        assert_eq!(kandinsky.estimated_gb, 4.4);
    }

    #[test]
    fn parses_repo_fake_config() {
        let cfg = Config::from_toml(include_str!("../config/fake.toml")).unwrap();
        assert_eq!(cfg.models.len(), 1);
        let fake = &cfg.models["fake-image"];
        assert_eq!(fake.modes, vec!["image"]);
        assert_eq!(fake.params["steps"].default, 3.0);
    }

    #[test]
    fn rejects_invalid_toml() {
        assert!(Config::from_toml("[server\nbind = ").is_err());
    }

    #[test]
    fn validates_model_defaults_and_reference_limits() {
        let cfg = Config::from_toml(
            r#"
            [models.ok]
            label = "OK"
            modes = ["image"]
            max_input_images = 2
            "#,
        )
        .unwrap();
        cfg.validate_models().expect("valid model config");

        let cfg = Config::from_toml(
            r#"
            [models.bad-default]
            label = "Bad Default"
            modes = ["image"]
            default_for = ["edit"]
            "#,
        )
        .unwrap();
        let err = cfg.validate_models().unwrap_err().to_string();
        assert!(err.contains("default_for"), "unexpected error: {err}");
        assert!(err.contains("only supports"), "unexpected error: {err}");

        let cfg = Config::from_toml(
            r#"
            [models.first]
            label = "First"
            modes = ["image"]
            default_for = ["image"]

            [models.second]
            label = "Second"
            modes = ["image"]
            default_for = ["image"]
            "#,
        )
        .unwrap();
        let err = cfg.validate_models().unwrap_err().to_string();
        assert!(
            err.contains("duplicate default model"),
            "unexpected error: {err}"
        );
        assert!(err.contains("image"), "unexpected error: {err}");

        let cfg = Config::from_toml(
            r#"
            [models.zero]
            label = "Zero"
            modes = ["edit"]
            max_input_images = 0
            "#,
        )
        .unwrap();
        let err = cfg.validate_models().unwrap_err().to_string();
        assert!(err.contains("max_input_images"), "unexpected error: {err}");

        let cfg = Config::from_toml(
            r#"
            [models.huge]
            label = "Huge"
            modes = ["edit"]
            max_input_images = 4294967296
            "#,
        )
        .unwrap();
        let err = cfg.validate_models().unwrap_err().to_string();
        assert!(
            err.contains("max_input_images must be at most 4294967295"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn default_model_key_prefers_configured_default_then_first_supporting() {
        let cfg = Config::from_toml(
            r#"
            [models.a]
            label = "A"
            modes = ["image", "edit"]

            [models.b]
            label = "B"
            modes = ["edit"]
            default_for = ["edit"]
            "#,
        )
        .unwrap();
        cfg.validate_models().unwrap();
        assert_eq!(cfg.default_model_key("image"), Some("a"));
        assert_eq!(cfg.default_model_key("edit"), Some("b"));
        assert_eq!(cfg.default_model_key("video"), None);
    }

    #[test]
    fn loopback_bind_works_without_auth() {
        for bind in [
            "127.0.0.1:7564",
            "127.0.0.2:7564",
            "[::1]:7564",
            "localhost:7564",
            "LOCALHOST:7564",
        ] {
            let mut config = Config::default();
            config.server.bind = bind.to_string();
            config
                .validate_bind_auth()
                .unwrap_or_else(|err| panic!("expected {bind} to be allowed without auth: {err}"));
        }
    }

    #[test]
    fn non_loopback_bind_requires_auth_token() {
        for bind in [
            "0.0.0.0:7564",
            "[::]:7564",
            "192.168.1.20:7564",
            "100.107.0.4:7564",
            "my-mac.tailnet.ts.net:7564",
        ] {
            let mut config = Config::default();
            config.server.bind = bind.to_string();
            let err = config
                .validate_bind_auth()
                .expect_err("non-loopback bind without auth must be rejected");
            assert!(
                err.to_string().contains("auth_token"),
                "error for {bind} should mention auth_token: {err}"
            );

            config.server.auth_token = Some("   ".to_string());
            assert!(
                config.validate_bind_auth().is_err(),
                "whitespace auth_token must not count as configured for {bind}"
            );

            config.server.auth_token = Some("secret".to_string());
            config
                .validate_bind_auth()
                .unwrap_or_else(|err| panic!("expected {bind} with auth_token to work: {err}"));
        }
    }
}
