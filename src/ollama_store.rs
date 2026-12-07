//! Ollama's model store on disk: models it already downloaded run here with no second copy.

use std::path::{Path, PathBuf};

/// A model found in Ollama's local store, with its GGUF blob and optional vision projector blob.
#[derive(Clone, Debug, PartialEq)]
pub struct OllamaModel {
    pub name: String,
    pub path: PathBuf,
    pub mmproj: Option<PathBuf>,
}

/// Where Ollama keeps its models (`OLLAMA_MODELS`, or `.ollama/models` in the home folder), if it has any.
pub fn dir() -> Option<PathBuf> {
    let dir = match std::env::var_os("OLLAMA_MODELS") {
        Some(dir) => dir.into(),
        None => {
            Path::new(&std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?).join(".ollama/models")
        }
    };
    dir.join("manifests").is_dir().then_some(dir)
}

/// Resolves the blob for the first layer matching `media_type`, refusing digests that could leave `blobs/`.
fn layer_blob(root: &Path, layers: &[serde_json::Value], media_type: &str) -> Option<PathBuf> {
    let layer = layers.iter().find(|l| l["mediaType"] == media_type)?;
    let hex = layer["digest"].as_str()?.strip_prefix("sha256:")?;
    // The digest names a file: never let it climb out of the blobs folder.
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let blob = root.join("blobs").join(format!("sha256-{hex}"));
    blob.is_file().then_some(blob)
}

/// The models in an Ollama store, by the names Ollama gives them (`qwen3:8b`, `hf.co/owner/repo:Q4_K_M`).
/// Its manifests name the GGUF blob (and vision projector blob, if any) each one runs on; the blobs have
/// no `.gguf` to be found by.
pub fn models(root: &Path) -> Vec<OllamaModel> {
    let manifests = root.join("manifests");
    let mut found = Vec::new();
    let mut stack = vec![manifests.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for path in entries.flatten().map(|e| e.path()) {
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            // manifests/<host>/<namespace…>/<name>/<tag>; Ollama's own `library` namespace is left out.
            let Ok(rel) = path.strip_prefix(&manifests) else { continue };
            let parts: Vec<String> = rel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let [host, name @ .., tag] = parts.as_slice() else { continue };
            if name.is_empty() {
                continue;
            }
            let name = match name {
                [ns, rest @ ..] if ns == "library" && host == "registry.ollama.ai" => rest.join("/"),
                _ if host == "registry.ollama.ai" => name.join("/"),
                _ => format!("{host}/{}", name.join("/")),
            };
            let Ok(manifest) = std::fs::read(&path) else { continue };
            let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap_or_default();
            let layers = manifest["layers"].as_array().map(Vec::as_slice).unwrap_or_default();
            let Some(blob) = layer_blob(root, layers, "application/vnd.ollama.image.model") else { continue };
            let mmproj = layer_blob(root, layers, "application/vnd.ollama.image.projector");
            found.push(OllamaModel { name: format!("{name}:{tag}"), path: blob, mmproj });
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("lair-ollama-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        root
    }

    fn write_manifest(root: &Path, dir: &str, tag: &str, model_digest: &str, projector_digest: Option<&str>) {
        let dir = root.join("manifests").join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut layers = vec![
            serde_json::json!({ "mediaType": "application/vnd.ollama.image.template", "digest": "sha256:00" }),
            serde_json::json!({ "mediaType": "application/vnd.ollama.image.model", "digest": model_digest }),
        ];
        if let Some(proj) = projector_digest {
            layers.push(serde_json::json!({
                "mediaType": "application/vnd.ollama.image.projector",
                "digest": proj
            }));
        }
        std::fs::write(dir.join(tag), serde_json::json!({ "layers": layers }).to_string()).unwrap();
    }

    #[test]
    fn ollama_manifests_name_their_blobs() {
        let root = temp_store("basic");
        for hex in ["ab12", "cd34"] {
            std::fs::write(root.join("blobs").join(format!("sha256-{hex}")), b"GGUF").unwrap();
        }
        write_manifest(&root, "registry.ollama.ai/library/qwen3", "8b", "sha256:ab12", None);
        write_manifest(&root, "hf.co/bartowski/Some-GGUF", "Q4_K_M", "sha256:cd34", None);
        write_manifest(&root, "registry.ollama.ai/library/gone", "latest", "sha256:ef56", None);
        write_manifest(&root, "registry.ollama.ai/library/evil", "x", "sha256:../../etc/passwd", None);
        write_manifest(&root, "registry.ollama.ai/library/empty", "x", "sha256:", None);

        let found = models(&root);
        assert_eq!(
            found,
            vec![
                OllamaModel {
                    name: "hf.co/bartowski/Some-GGUF:Q4_K_M".into(),
                    path: root.join("blobs/sha256-cd34"),
                    mmproj: None,
                },
                OllamaModel { name: "qwen3:8b".into(), path: root.join("blobs/sha256-ab12"), mmproj: None },
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ollama_vision_models_resolve_valid_projectors_only() {
        let root = temp_store("vision");
        for hex in ["aa11", "bb22", "cc33", "dd44"] {
            std::fs::write(root.join("blobs").join(format!("sha256-{hex}")), b"GGUF").unwrap();
        }
        // A real file outside blobs/ to prove traversal is blocked even when the target exists.
        std::fs::write(root.join("secret"), b"nope").unwrap();

        write_manifest(&root, "registry.ollama.ai/library/gemma3", "4b", "sha256:aa11", Some("sha256:bb22"));
        write_manifest(&root, "registry.ollama.ai/library/missing-proj", "7b", "sha256:cc33", Some("sha256:9999"));
        write_manifest(
            &root,
            "registry.ollama.ai/library/evil-proj",
            "7b",
            "sha256:dd44",
            Some("sha256:../../etc/passwd"),
        );
        write_manifest(&root, "registry.ollama.ai/library/evil-sibling", "7b", "sha256:dd44", Some("sha256:../secret"));

        let found = models(&root);
        assert_eq!(
            found,
            vec![
                OllamaModel { name: "evil-proj:7b".into(), path: root.join("blobs/sha256-dd44"), mmproj: None },
                OllamaModel { name: "evil-sibling:7b".into(), path: root.join("blobs/sha256-dd44"), mmproj: None },
                OllamaModel {
                    name: "gemma3:4b".into(),
                    path: root.join("blobs/sha256-aa11"),
                    mmproj: Some(root.join("blobs/sha256-bb22")),
                },
                OllamaModel { name: "missing-proj:7b".into(), path: root.join("blobs/sha256-cc33"), mmproj: None },
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
