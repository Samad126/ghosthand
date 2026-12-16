//! Speech models for the built-in local engine: a pinned manifest, an explicit installer
//! (resumable, SHA-256 verified, atomic), and the choice of model for a language.
//!
//! Models are never bundled and never fetched silently: [`install`] runs only when the user asks
//! (`ghosthand speech-model install`, or the button in the desktop app) after seeing the size and
//! licence. Everything here works offline once a model is installed. This module has no engine
//! dependency, so it is always compiled.

use ghosthand_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The model architecture, which decides how the engine loads the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Moonshine,
    Whisper,
}

/// One file of a model: where it is, what it is for, and what it must hash to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFile {
    pub name: String,
    /// What the engine uses it for: `tokens`, `encoder`, `decoder`, `preprocessor`,
    /// `uncached_decoder`, `cached_decoder`.
    pub role: String,
    pub size: u64,
    pub sha256: String,
}

/// A downloadable speech model, pinned to one revision of one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub title: String,
    pub family: Family,
    /// ISO-639-1 codes the model can transcribe, or `"*"` for any (multilingual Whisper).
    pub languages: Vec<String>,
    pub repo: String,
    /// Pinned Hugging Face commit: the files cannot change underneath us.
    pub revision: String,
    pub licence: String,
    pub licence_url: String,
    pub note: String,
    pub files: Vec<ModelFile>,
    /// Where the files are fetched from (overridden in tests).
    pub base_url: String,
}

struct Entry {
    id: &'static str,
    title: &'static str,
    family: Family,
    languages: &'static [&'static str],
    repo: &'static str,
    revision: &'static str,
    licence: &'static str,
    licence_url: &'static str,
    note: &'static str,
    /// `(file name, role, size, sha256)`
    files: &'static [(&'static str, &'static str, u64, &'static str)],
}

pub const HF_BASE: &str = "https://huggingface.co";

// Sizes and hashes come from the Hugging Face API at the pinned commit (the LFS sha256, or a
// hash computed over the downloaded file for the small non-LFS token files).
// The list is in order of preference when several installed models fit.
const BUILTIN: &[Entry] = &[
    Entry {
        id: "moonshine-base-en",
        title: "Moonshine base (English)",
        family: Family::Moonshine,
        languages: &["en"],
        repo: "csukuangfj/sherpa-onnx-moonshine-base-en-int8",
        revision: "052b0798ad1bf046a140fdd4efcd9426530fa3f5",
        licence: "MIT",
        licence_url: "https://github.com/moonshine-ai/moonshine/blob/main/LICENSE",
        note: "More accurate than tiny, English only.",
        files: &[
            (
                "preprocess.onnx",
                "preprocessor",
                14077290,
                "ffa630d395c5ccf76f5d4954be5b882df76aaf6491519ec01fd82ea7a3819fb2",
            ),
            (
                "encode.int8.onnx",
                "encoder",
                50311494,
                "7e38770f776f2e5583a53b052936005df2ba5c833d7e09c2a5fd796b94bf73e2",
            ),
            (
                "uncached_decode.int8.onnx",
                "uncached_decoder",
                122120451,
                "c01f4b35093bcac20d352d23a75a539e772964579f9d024a90e5e6f09cae9987",
            ),
            (
                "cached_decode.int8.onnx",
                "cached_decoder",
                99983837,
                "2db74e51cedf64a8b1be3c8192e0bb5e4923af0e90bd9e87f8e8771873f8ea03",
            ),
            (
                "tokens.txt",
                "tokens",
                436688,
                "1165c2aeb9f72f457a83be2d459a09054f27490acd9b41bd43794dfd25e296ea",
            ),
        ],
    },
    Entry {
        id: "moonshine-tiny-en",
        title: "Moonshine tiny (English)",
        family: Family::Moonshine,
        languages: &["en"],
        repo: "csukuangfj/sherpa-onnx-moonshine-tiny-en-int8",
        revision: "bf2b762c076d8ea61e2af0b3851c9564fb77552e",
        licence: "MIT",
        licence_url: "https://github.com/moonshine-ai/moonshine/blob/main/LICENSE",
        note: "Fast, English only: the default for short voice commands.",
        files: &[
            (
                "preprocess.onnx",
                "preprocessor",
                6800738,
                "f33addce61a143460fe753b5ee5b7db255e5140b5b779c065b94f6c83ff0bf4e",
            ),
            (
                "encode.int8.onnx",
                "encoder",
                18249187,
                "8774dfba578de027ec6595c2c654a0836434489bc963a0db124a7f181f571acb",
            ),
            (
                "uncached_decode.int8.onnx",
                "uncached_decoder",
                53216096,
                "216737000dd5881a17aa043f6bbd286add33e4c3b0ae257153e2ec15438bdc41",
            ),
            (
                "cached_decode.int8.onnx",
                "cached_decoder",
                45264830,
                "2aff28bba6a03d8dcf5c9feac45462629bae37317442299f28115ad09da773f6",
            ),
            (
                "tokens.txt",
                "tokens",
                436688,
                "1165c2aeb9f72f457a83be2d459a09054f27490acd9b41bd43794dfd25e296ea",
            ),
        ],
    },
    Entry {
        id: "whisper-turbo",
        title: "Whisper large-v3-turbo (multilingual)",
        family: Family::Whisper,
        languages: &["*"],
        repo: "csukuangfj/sherpa-onnx-whisper-turbo",
        revision: "2ca6ff69fc878651b770880507669577ac41c2ff",
        licence: "MIT",
        licence_url: "https://github.com/openai/whisper/blob/main/LICENSE",
        note:
            "Best quality for languages other than English (such as Azerbaijani), large download.",
        files: &[
            (
                "turbo-encoder.int8.onnx",
                "encoder",
                674716297,
                "b02dcdf54f348741e93fe732b67d933c8dcb6735655f710640143081db38878b",
            ),
            (
                "turbo-decoder.int8.onnx",
                "decoder",
                361080764,
                "20accd02388482eb3a46bd615631adfdc85e1eb2c7db9ea3f02a40ffe6b81547",
            ),
            (
                "turbo-tokens.txt",
                "tokens",
                816730,
                "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126",
            ),
        ],
    },
    Entry {
        id: "whisper-small",
        title: "Whisper small (multilingual)",
        family: Family::Whisper,
        languages: &["*"],
        repo: "csukuangfj/sherpa-onnx-whisper-small",
        revision: "8f3c18b358db4d1f2fc1eae49d75cd20989e4309",
        licence: "MIT",
        licence_url: "https://github.com/openai/whisper/blob/main/LICENSE",
        note: "Smaller multilingual model; weaker on languages with little training data.",
        files: &[
            (
                "small-encoder.int8.onnx",
                "encoder",
                112442483,
                "4cbe7b22fa9026b843b60a68640c747de05bafb1a11b57edc0e66c232d9f33a9",
            ),
            (
                "small-decoder.int8.onnx",
                "decoder",
                262226114,
                "acad50b5c782696e91b55914cc5ab4f756f1532f76e22aa6fc615f39fb69a8ee",
            ),
            (
                "small-tokens.txt",
                "tokens",
                816730,
                "b34b360dbb493e781e479794586d661700670d65564001f23024971d1f2fa126",
            ),
        ],
    },
];

/// The built-in models, in order of preference.
pub fn builtin() -> Vec<ModelSpec> {
    BUILTIN
        .iter()
        .map(|e| ModelSpec {
            id: e.id.into(),
            title: e.title.into(),
            family: e.family,
            languages: e.languages.iter().map(|s| s.to_string()).collect(),
            repo: e.repo.into(),
            revision: e.revision.into(),
            licence: e.licence.into(),
            licence_url: e.licence_url.into(),
            note: e.note.into(),
            files: e
                .files
                .iter()
                .map(|(n, r, s, h)| ModelFile {
                    name: n.to_string(),
                    role: r.to_string(),
                    size: *s,
                    sha256: h.to_string(),
                })
                .collect(),
            base_url: HF_BASE.into(),
        })
        .collect()
}

impl ModelSpec {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn url(&self, file: &ModelFile) -> String {
        format!(
            "{}/{}/resolve/{}/{}",
            self.base_url.trim_end_matches('/'),
            self.repo,
            self.revision,
            file.name
        )
    }

    /// The path of the file with this role, inside the model's directory.
    pub fn file_path(&self, dir: &Path, role: &str) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|f| f.role == role)
            .map(|f| dir.join(&f.name))
    }

    /// Can this model transcribe `lang` (a normalised ISO-639-1 code)? `None` always can.
    pub fn supports(&self, lang: Option<&str>) -> bool {
        match lang {
            None => true,
            Some(l) => self.languages.iter().any(|x| x == "*" || x == l),
        }
    }

    pub fn is_multilingual(&self) -> bool {
        self.languages.iter().any(|x| x == "*")
    }

    /// The model's directory under the models root.
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(&self.id)
    }
}

/// Where models are kept: `dir` if given, else `$XDG_DATA_HOME/ghosthand/models`, else
/// `~/.local/share/ghosthand/models`.
pub fn model_root(dir: Option<&Path>) -> PathBuf {
    if let Some(d) = dir {
        return d.to_path_buf();
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ghosthand").join("models")
}

/// `az-AZ`, `AZ`, `az_az` become `az`; `""` and `auto` mean "not set".
pub fn normalize_language(lang: Option<&str>) -> Option<String> {
    let l = lang?.trim().to_lowercase();
    let primary = l.split(['-', '_']).next().unwrap_or("");
    if primary.is_empty() || primary == "auto" {
        None
    } else {
        Some(primary.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    /// Some files are downloaded (an interrupted install): run install again to resume.
    Partial,
    Installed,
}

#[derive(Serialize, Deserialize)]
struct Marker {
    id: String,
    revision: String,
    files: Vec<ModelFile>,
}

const MARKER: &str = "installed.json";

/// Is the model installed? Cheap: the marker written after verification must match this
/// manifest's revision and every file must still have its size. ([`verify`] re-hashes.)
pub fn status(spec: &ModelSpec, root: &Path) -> Status {
    let dir = spec.dir(root);
    let marked = std::fs::read(dir.join(MARKER))
        .ok()
        .and_then(|b| serde_json::from_slice::<Marker>(&b).ok())
        .is_some_and(|m| m.id == spec.id && m.revision == spec.revision && m.files == spec.files);
    let sizes_ok = spec
        .files
        .iter()
        .all(|f| std::fs::metadata(dir.join(&f.name)).is_ok_and(|m| m.len() == f.size));
    if marked && sizes_ok {
        return Status::Installed;
    }
    let any = dir.exists()
        && std::fs::read_dir(&dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);
    if any {
        Status::Partial
    } else {
        Status::NotInstalled
    }
}

/// The installed models, in the manifest's order of preference.
pub fn installed(manifest: &[ModelSpec], root: &Path) -> Vec<ModelSpec> {
    manifest
        .iter()
        .filter(|m| status(m, root) == Status::Installed)
        .cloned()
        .collect()
}

/// Pick the model to use from the installed ones (in order of preference).
///
/// `pinned` (`voice.local_model`) must be installed and must support `language`. Otherwise the
/// first installed model that supports `language` wins; with no language, simply the first.
pub fn choose(
    installed: &[ModelSpec],
    pinned: Option<&str>,
    language: Option<&str>,
) -> Result<ModelSpec> {
    let lang = normalize_language(language);
    let lang = lang.as_deref();
    if let Some(id) = pinned.filter(|p| !p.is_empty() && *p != "auto") {
        let m = installed.iter().find(|m| m.id == id).ok_or_else(|| {
            Error::Config(format!(
                "voice.local_model = \"{id}\" is not installed. Install it with: ghosthand speech-model install {id}"
            ))
        })?;
        if !m.supports(lang) {
            return Err(Error::Config(format!(
                "{} cannot transcribe \"{}\" (it supports: {}). Pick another voice.local_model or voice.language",
                m.id,
                lang.unwrap_or(""),
                m.languages.join(", ")
            )));
        }
        return Ok(m.clone());
    }
    if let Some(m) = installed.iter().find(|m| m.supports(lang)) {
        return Ok(m.clone());
    }
    match lang {
        Some(l) => Err(Error::Config(format!(
            "no installed speech model can transcribe \"{l}\". Install a multilingual one: ghosthand speech-model install whisper-small (or whisper-turbo)"
        ))),
        None => Err(Error::Config(
            "no speech model is installed. Run: ghosthand speech-model install".into(),
        )),
    }
}

/// Look the ids up in the manifest.
pub fn select(manifest: &[ModelSpec], ids: &[String]) -> Result<Vec<ModelSpec>> {
    let mut out: Vec<ModelSpec> = vec![];
    for id in ids {
        let m = manifest.iter().find(|m| &m.id == id).ok_or_else(|| {
            Error::Config(format!(
                "unknown speech model \"{id}\". Known: {}",
                manifest
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        if !out.iter().any(|o| o.id == m.id) {
            out.push(m.clone());
        }
    }
    Ok(out)
}

/// Read the answer to the interactive picker: numbers separated by spaces or commas (1-based),
/// `all`, or nothing / `q` to cancel. Returns 0-based indexes, ascending, without duplicates.
pub fn parse_picker(input: &str, n: usize) -> Result<Vec<usize>> {
    let t = input.trim().to_lowercase();
    if t.is_empty() || t == "q" || t == "quit" || t == "none" {
        return Ok(vec![]);
    }
    if t == "all" || t == "a" {
        return Ok((0..n).collect());
    }
    let mut out = vec![];
    for part in t.split([' ', ',', ';']).filter(|p| !p.is_empty()) {
        let k: usize = part
            .parse()
            .map_err(|_| Error::Config(format!("\"{part}\" is not a number from the list")))?;
        if k == 0 || k > n {
            return Err(Error::Config(format!("{k} is not in the list (1-{n})")));
        }
        if !out.contains(&(k - 1)) {
            out.push(k - 1);
        }
    }
    out.sort_unstable();
    Ok(out)
}

pub fn human_bytes(b: u64) -> String {
    if b >= 1_000_000_000 {
        format!("{:.2} GB", b as f64 / 1e9)
    } else {
        format!("{:.0} MB", b as f64 / 1e6)
    }
}

/// What the user must see and agree to before anything is downloaded.
pub fn consent_text(specs: &[ModelSpec]) -> String {
    let mut s = String::new();
    for m in specs {
        s += &format!(
            "  {} - {}, {}, licence {} ({})\n    from {}/{} at {}\n",
            m.id,
            m.title,
            human_bytes(m.total_bytes()),
            m.licence,
            m.licence_url,
            m.base_url.trim_end_matches('/'),
            m.repo,
            &m.revision[..m.revision.len().min(12)]
        );
    }
    let total: u64 = specs.iter().map(|m| m.total_bytes()).sum();
    s += &format!(
        "  total download: {} (stored under the models directory, nothing else is changed)\n",
        human_bytes(total)
    );
    s
}

/// Progress of an install, reported per chunk.
#[derive(Debug, Clone)]
pub struct Progress {
    pub model: String,
    pub file: String,
    pub done: u64,
    pub total: u64,
}

fn io(e: std::io::Error, what: &str) -> Error {
    Error::Config(format!("{what}: {e}"))
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['/', '\\'])
        && name != "."
        && name != ".."
        && !name.starts_with('.')
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

async fn hash_file(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || sha256_file(&path))
        .await
        .map_err(|e| Error::Config(format!("hashing failed: {e}")))?
        .map_err(|e| io(e, "reading a downloaded file"))
}

/// Re-hash every file of an installed model against the manifest.
pub async fn verify(spec: &ModelSpec, root: &Path) -> Result<()> {
    for f in &spec.files {
        let p = spec.dir(root).join(&f.name);
        let got = hash_file(p).await.map_err(|_| {
            Error::Config(format!("{}: {} is missing or unreadable", spec.id, f.name))
        })?;
        if got != f.sha256 {
            return Err(Error::Config(format!(
                "{}: {} does not match its pinned SHA-256 (reinstall it)",
                spec.id, f.name
            )));
        }
    }
    Ok(())
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .expect("reqwest client")
}

/// Download one file into `<name>.part`, resuming a partial one, check its SHA-256 and rename it
/// into place. A wrong hash deletes the partial file; a dropped connection keeps it.
async fn fetch_file(
    client: &reqwest::Client,
    spec: &ModelSpec,
    file: &ModelFile,
    dir: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let fin = dir.join(&file.name);
    if std::fs::metadata(&fin).is_ok_and(|m| m.len() == file.size)
        && hash_file(fin.clone()).await? == file.sha256
    {
        return Ok(()); // verified by an earlier run
    }
    let part = dir.join(format!("{}.part", file.name));
    let report = |done: u64| {
        progress(Progress {
            model: spec.id.clone(),
            file: file.name.clone(),
            done,
            total: file.size,
        })
    };
    for attempt in 0..2 {
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > file.size {
            let _ = std::fs::remove_file(&part);
            continue;
        }
        if have < file.size {
            let mut req = client.get(spec.url(file));
            if have > 0 {
                req = req.header("Range", format!("bytes={have}-"));
            }
            let mut resp = req
                .send()
                .await
                .map_err(|e| Error::Config(format!("download of {} failed: {e}", file.name)))?;
            let status = resp.status();
            if status.as_u16() == 416 && attempt == 0 {
                let _ = std::fs::remove_file(&part); // our partial file no longer fits: start over
                continue;
            }
            if !status.is_success() {
                return Err(Error::Config(format!(
                    "download of {} failed: HTTP {status} from {}",
                    file.name,
                    spec.url(file)
                )));
            }
            let resumed = status.as_u16() == 206 && have > 0;
            let mut out = if resumed {
                tokio::fs::OpenOptions::new().append(true).open(&part).await
            } else {
                tokio::fs::File::create(&part).await
            }
            .map_err(|e| io(e, "writing the download"))?;
            let mut done = if resumed { have } else { 0 };
            report(done);
            while let Some(chunk) = resp.chunk().await.map_err(|e| {
                Error::Config(format!(
                    "download of {} interrupted: {e}. Run the install again to resume",
                    file.name
                ))
            })? {
                out.write_all(&chunk)
                    .await
                    .map_err(|e| io(e, "writing the download"))?;
                done += chunk.len() as u64;
                report(done.min(file.size));
            }
            out.flush()
                .await
                .map_err(|e| io(e, "writing the download"))?;
        }
        let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if size != file.size {
            return Err(Error::Config(format!(
                "download of {} is incomplete ({size} of {} bytes). Run the install again to resume",
                file.name, file.size
            )));
        }
        let got = hash_file(part.clone()).await?;
        if got != file.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(Error::Config(format!(
                "{}: SHA-256 mismatch (got {got}, expected {}). The download was discarded",
                file.name, file.sha256
            )));
        }
        std::fs::rename(&part, &fin).map_err(|e| io(e, "moving the file into place"))?;
        return Ok(());
    }
    Err(Error::Config(format!("could not download {}", file.name)))
}

/// Download and verify every file of `spec` under `root`. The caller has already shown
/// [`consent_text`] and been told yes: this function fetches without asking.
pub async fn install(
    spec: &ModelSpec,
    root: &Path,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<()> {
    for f in &spec.files {
        if !safe_name(&f.name) {
            return Err(Error::Config(format!(
                "unsafe file name in manifest: {}",
                f.name
            )));
        }
    }
    if !safe_name(&spec.id) {
        return Err(Error::Config(format!("unsafe model id: {}", spec.id)));
    }
    let dir = spec.dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| io(e, "creating the model directory"))?;
    let _ = std::fs::remove_file(dir.join(MARKER)); // not "installed" until all files verify
    let client = http();
    for f in &spec.files {
        fetch_file(&client, spec, f, &dir, progress).await?;
    }
    let marker = serde_json::to_vec_pretty(&Marker {
        id: spec.id.clone(),
        revision: spec.revision.clone(),
        files: spec.files.clone(),
    })
    .map_err(|e| Error::Config(e.to_string()))?;
    let tmp = dir.join(format!("{MARKER}.tmp"));
    std::fs::write(&tmp, marker).map_err(|e| io(e, "writing the install marker"))?;
    std::fs::rename(&tmp, dir.join(MARKER)).map_err(|e| io(e, "writing the install marker"))?;
    Ok(())
}

/// Delete a model's directory. Returns whether anything was there.
pub fn remove(spec: &ModelSpec, root: &Path) -> Result<bool> {
    if !safe_name(&spec.id) {
        return Err(Error::Config(format!("unsafe model id: {}", spec.id)));
    }
    let dir = spec.dir(root);
    if !dir.exists() {
        return Ok(false);
    }
    let _ = std::fs::remove_file(dir.join(MARKER)); // first, so a half-removed model is not "installed"
    std::fs::remove_dir_all(&dir).map_err(|e| io(e, "removing the model"))?;
    Ok(true)
}
