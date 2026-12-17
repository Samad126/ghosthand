//! Updating Veilrig from its GitHub releases, so nobody has to download and install by hand.
//!
//! How it works: ask GitHub for the latest published (not draft, not pre-release) release, pick
//! the installer that belongs to this product and system, download it, check it against the
//! release's `SHA256SUMS`, and hand it to the system's own installer:
//!
//! | | CLI | Desktop app |
//! |---|---|---|
//! | Windows | `.msi` through `msiexec` (one UAC prompt) | `.msi` through `msiexec` |
//! | macOS | `.pkg` through `installer`, with the administrator password prompt | the `.app` is swapped in place |
//! | Linux | `.deb` through `pkexec dpkg -i` | same |
//!
//! The checksum protects against a damaged or truncated download, and the download comes over
//! HTTPS from GitHub; it is not a signature, so it does not protect against someone who can
//! publish to the repository. (Signing the installers is what closes that gap.)
//!
//! Nothing is installed without being asked: checking is passive, and [`install`] runs only when
//! the person presses the button or runs `veilrig update`.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use veilrig_core::{Error, Result};

pub const REPO: &str = "Samad126/veilrig";

/// The version this program was built as.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Cli,
    Desktop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub version: String,
    pub asset: Asset,
    /// The release's `SHA256SUMS`, when it has one.
    pub sums: Option<Asset>,
}

/// `1.2.3`, `v1.2.3` or `1.2.3-rc1` as numbers plus whether it is a pre-release.
fn parse_version(v: &str) -> Option<([u64; 3], bool)> {
    let v = v.trim().trim_start_matches('v');
    let (core, pre) = match v.split_once('-') {
        Some((c, _)) => (c, true),
        None => (v, false),
    };
    let mut it = core.split('.');
    let mut n = [0u64; 3];
    for slot in &mut n {
        *slot = it.next()?.parse().ok()?;
    }
    it.next().is_none().then_some((n, pre))
}

/// Is `latest` a newer version than `current`? A release beats a pre-release of the same number.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some((c, c_pre)), Some((l, l_pre))) => (l, !l_pre) > (c, !c_pre),
        _ => false,
    }
}

/// The installer's file name for this product on this system, as `release.yml` names them.
/// `None` where there is no installer (an unsupported system).
pub fn asset_name(product: Product, version: &str, os: &str, arch: &str) -> Option<String> {
    let base = match product {
        Product::Cli => "veilrig",
        Product::Desktop => "veilrig-desktop",
    };
    let tail = match (os, arch, product) {
        ("windows", "x86_64", _) => "windows-x64.msi",
        ("macos", _, Product::Cli) => "macos-universal.pkg",
        ("macos", _, Product::Desktop) => "macos-universal.app.zip",
        ("linux", "x86_64", _) => "linux-amd64.deb",
        _ => return None,
    };
    Some(format!("{base}-{version}-{tail}"))
}

/// Lower-case hex SHA-256 of `data`.
fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The hash for `name` in a `sha256sum`-style listing (`<hex>  <file>` per line).
pub fn parse_sums(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| hash.to_lowercase())
    })
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("veilrig-updater")
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(Error::platform)
}

/// Is there a newer release with an installer for this system? `base` is the host that serves
/// both the API and the release pages (tests point it at a local server); `None` uses GitHub.
pub async fn check_at(base: Option<&str>, product: Product) -> Result<Option<Available>> {
    let (api, web) = match base {
        Some(b) => (b, b),
        None => ("https://api.github.com", "https://github.com"),
    };
    let resp = client()?
        .get(format!("{api}/repos/{REPO}/releases/latest"))
        .header("accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| Error::platform(format!("cannot reach GitHub: {e}")))?;
    // GitHub answers 404 for "no published release yet" (drafts and pre-releases do not count),
    // which just means there is nothing newer.
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    // Unauthenticated API calls are limited to 60 an hour per IP address (shared by everyone
    // behind the same router), and the answer is 403 or 429. The release page is not limited.
    if is_rate_limited(resp.status()) {
        tracing::info!("GitHub API rate limit reached; reading the release page instead");
        return check_via_web(web, product).await;
    }
    let rel: ApiRelease = resp
        .error_for_status()
        .map_err(|e| Error::platform(format!("GitHub answered: {e}")))?
        .json()
        .await
        .map_err(|e| Error::platform(format!("unexpected answer from GitHub: {e}")))?;
    let version = rel.tag_name.trim_start_matches('v').to_string();
    if !is_newer(current_version(), &version) {
        return Ok(None);
    }
    let want = wanted_asset(product, &version)?;
    let find = |n: &str| {
        rel.assets.iter().find(|a| a.name == n).map(|a| Asset {
            name: a.name.clone(),
            url: a.browser_download_url.clone(),
        })
    };
    let asset = find(&want)
        .ok_or_else(|| Error::platform(format!("release {version} has no file named {want}")))?;
    Ok(Some(Available {
        version,
        asset,
        sums: find("SHA256SUMS"),
    }))
}

fn is_rate_limited(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
}

fn wanted_asset(product: Product, version: &str) -> Result<String> {
    asset_name(
        product,
        version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
    .ok_or_else(|| Error::Unsupported("no installer exists for this system".into()))
}

/// The tag in a `.../releases/tag/<tag>` redirect target.
fn tag_from_location(location: &str) -> Option<&str> {
    let tag = location.split("/releases/tag/").nth(1)?;
    let tag = tag.split(['?', '#']).next()?.trim_end_matches('/');
    (!tag.is_empty() && !tag.contains('/')).then_some(tag)
}

/// The same check without the API: `/releases/latest` on the website redirects to the newest
/// release's tag page, and the installers sit at predictable download addresses.
async fn check_via_web(web: &str, product: Product) -> Result<Option<Available>> {
    let c = reqwest::Client::builder()
        .user_agent("veilrig-updater")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(Error::platform)?;
    let resp = c
        .get(format!("{web}/{REPO}/releases/latest"))
        .send()
        .await
        .map_err(|e| Error::platform(format!("cannot reach GitHub: {e}")))?;
    let tag = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .and_then(tag_from_location)
        .map(str::to_string);
    let Some(tag) = tag else {
        return Err(Error::platform(
            "GitHub's request limit was reached and the release page gave no answer; try again in an hour",
        ));
    };
    let version = tag.trim_start_matches('v').to_string();
    if !is_newer(current_version(), &version) {
        return Ok(None);
    }
    let file = |name: String| Asset {
        url: format!("{web}/{REPO}/releases/download/{tag}/{name}"),
        name,
    };
    Ok(Some(Available {
        asset: file(wanted_asset(product, &version)?),
        sums: Some(file("SHA256SUMS".into())),
        version,
    }))
}

pub async fn check(product: Product) -> Result<Option<Available>> {
    check_at(None, product).await
}

/// Download the installer to a fresh private directory and verify it. A file that does not match
/// its published hash is deleted and reported. A release without `SHA256SUMS` is refused.
pub async fn download(a: &Available) -> Result<PathBuf> {
    let sums = a.sums.as_ref().ok_or_else(|| {
        Error::platform("the release has no SHA256SUMS, so the file cannot be checked")
    })?;
    let c = client()?;
    let get = |url: String| {
        let c = c.clone();
        async move {
            c.get(url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| Error::platform(format!("download failed: {e}")))
        }
    };
    let sums_text = get(sums.url.clone())
        .await?
        .text()
        .await
        .map_err(|e| Error::platform(format!("download failed: {e}")))?;
    let want = parse_sums(&sums_text, &a.asset.name)
        .ok_or_else(|| Error::platform(format!("SHA256SUMS does not list {}", a.asset.name)))?;
    let bytes = get(a.asset.url.clone())
        .await?
        .bytes()
        .await
        .map_err(|e| Error::platform(format!("download failed: {e}")))?;
    let got = sha256_hex(&bytes);
    if got != want {
        return Err(Error::platform(format!(
            "the downloaded file does not match its checksum (expected {want}, got {got}); nothing was installed"
        )));
    }
    let dir = std::env::temp_dir().join(format!(
        "veilrig-update-{}-{}",
        std::process::id(),
        a.version
    ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&a.asset.name);
    std::fs::write(&path, &bytes)?;
    Ok(path)
}

/// What happened when the installer was started.
#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    /// The installer is running on its own; this program should exit so it can replace files.
    ExitNow,
    /// Something is left for the person to do.
    Manual(String),
}

/// Characters a path may contain before it is put into a script for the system's installer.
fn safe_path(p: &Path) -> Option<&str> {
    let s = p.to_str()?;
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
        .then_some(s)
}

/// Start the system installer for a verified download.
pub fn install(product: Product, file: &Path) -> Result<Installed> {
    use std::process::{Command, Stdio};
    let spawn = |c: &mut Command| {
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| Error::platform(format!("cannot start the installer: {e}")))
    };
    // Run an installer that asks for a password and wait for it, so the person is told how it ended.
    let run = |c: &mut Command| -> Result<()> {
        let out = c
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Error::platform(format!("cannot start the installer: {e}")))?;
        if out.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&out.stderr);
        let text = text.trim();
        Err(Error::platform(match out.status.code() {
            Some(126) => "the installation was not authorised".to_string(),
            Some(127) => "no authentication agent is running to ask for the password".to_string(),
            _ if text.is_empty() => format!("the installer failed ({})", out.status),
            _ => format!("the installer failed: {text}"),
        }))
    };
    if cfg!(windows) {
        // Upgrades in place (the packages share an upgrade code); Windows asks for permission.
        spawn(
            Command::new("msiexec")
                .args(["/i"])
                .arg(file)
                .args(["/passive", "/norestart"]),
        )?;
        return Ok(Installed::ExitNow);
    }
    if cfg!(target_os = "macos") {
        return match product {
            Product::Cli => {
                let p = safe_path(file)
                    .ok_or_else(|| Error::platform("unexpected characters in the download path"))?;
                // The administrator password prompt is macOS's own.
                run(Command::new("osascript").args([
                    "-e",
                    &format!(
                        "do shell script \"/usr/sbin/installer -pkg {p} -target /\" with administrator privileges"
                    ),
                ]))?;
                Ok(Installed::Manual(
                    "Veilrig is updated. Start it again to use the new version.".into(),
                ))
            }
            Product::Desktop => replace_mac_app(file).map(|()| Installed::ExitNow),
        };
    }
    // Linux
    let p = file
        .to_str()
        .ok_or_else(|| Error::platform("unexpected characters in the download path"))?;
    if which("pkexec") {
        run(Command::new("pkexec").args(["dpkg", "-i", p]))?;
        Ok(Installed::Manual(
            "Updated. Close and start Veilrig again to use the new version.".into(),
        ))
    } else {
        Ok(Installed::Manual(format!(
            "Install it with: sudo dpkg -i {p}"
        )))
    }
}

fn which(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// macOS desktop app: unpack the downloaded `.app.zip` next to the running app, swap them, and
/// start the new one. The bundle keeps the signature it was built with.
fn replace_mac_app(zip: &Path) -> Result<()> {
    use std::process::Command;
    let exe = std::env::current_exe()?;
    // .../Veilrig.app/Contents/MacOS/veilrig-ui
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|b| b.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| Error::Unsupported("this is not running from an app bundle".into()))?
        .to_path_buf();
    let parent = bundle
        .parent()
        .ok_or_else(|| Error::platform("the app has no folder"))?;
    let staging = parent.join(".Veilrig-update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| {
        Error::platform(format!(
            "cannot write next to the app ({e}); move it to your Applications folder"
        ))
    })?;
    let ok = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip)
        .arg(&staging)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let fresh = std::fs::read_dir(&staging)
        .ok()
        .and_then(|mut d| d.find_map(|e| e.ok().map(|e| e.path())))
        .filter(|p| p.extension().is_some_and(|e| e == "app"));
    let Some(fresh) = fresh.filter(|_| ok) else {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(Error::platform("the downloaded app could not be unpacked"));
    };
    let old = parent.join(".Veilrig-old.app");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&bundle, &old)?;
    if let Err(e) = std::fs::rename(&fresh, &bundle) {
        let _ = std::fs::rename(&old, &bundle); // put the old one back
        return Err(e.into());
    }
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::remove_dir_all(&staging);
    Command::new("/usr/bin/open")
        .arg("-n")
        .arg(&bundle)
        .spawn()
        .map_err(|e| Error::platform(format!("updated, but cannot restart: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers_and_releases_beat_candidates() {
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.1.9", "0.2.0"));
        assert!(is_newer("0.9.0", "v0.10.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("0.2.0-rc1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0-rc1"));
        assert!(!is_newer("0.1.0", "banana"));
    }

    #[test]
    fn asset_names_match_the_release_workflow() {
        use Product::*;
        let n = |p, os, arch| asset_name(p, "1.2.3", os, arch);
        assert_eq!(
            n(Cli, "windows", "x86_64").unwrap(),
            "veilrig-1.2.3-windows-x64.msi"
        );
        assert_eq!(
            n(Desktop, "windows", "x86_64").unwrap(),
            "veilrig-desktop-1.2.3-windows-x64.msi"
        );
        assert_eq!(
            n(Cli, "macos", "aarch64").unwrap(),
            "veilrig-1.2.3-macos-universal.pkg"
        );
        assert_eq!(
            n(Desktop, "macos", "x86_64").unwrap(),
            "veilrig-desktop-1.2.3-macos-universal.app.zip"
        );
        assert_eq!(
            n(Cli, "linux", "x86_64").unwrap(),
            "veilrig-1.2.3-linux-amd64.deb"
        );
        assert!(n(Cli, "linux", "aarch64").is_none());
    }

    #[test]
    fn checksums_are_found_by_file_name() {
        let text = "ABC123  veilrig-1.0.0-linux-amd64.deb\ndef456 *other.msi\n";
        assert_eq!(
            parse_sums(text, "veilrig-1.0.0-linux-amd64.deb").unwrap(),
            "abc123"
        );
        assert_eq!(parse_sums(text, "other.msi").unwrap(), "def456");
        assert!(parse_sums(text, "missing").is_none());
    }

    #[test]
    fn only_plain_paths_go_into_a_script() {
        assert!(safe_path(Path::new("/tmp/veilrig-update-1/x.pkg")).is_some());
        assert!(safe_path(Path::new("/tmp/a b/x.pkg")).is_none());
        assert!(safe_path(Path::new("/tmp/a\"; rm -rf /; \"/x.pkg")).is_none());
    }

    #[test]
    fn reads_the_tag_from_a_release_redirect() {
        assert_eq!(
            tag_from_location("https://github.com/Samad126/veilrig/releases/tag/v0.3.0"),
            Some("v0.3.0")
        );
        assert_eq!(
            tag_from_location("/Samad126/veilrig/releases/tag/v1?x=1"),
            Some("v1")
        );
        assert_eq!(tag_from_location("https://github.com/login"), None);
    }

    #[tokio::test]
    async fn rate_limit_falls_back_to_the_release_page() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/repos/{REPO}/releases/latest")))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/{REPO}/releases/latest")))
            .respond_with(ResponseTemplate::new(302).insert_header(
                "location",
                format!("{}/{REPO}/releases/tag/v99.0.0", server.uri()).as_str(),
            ))
            .mount(&server)
            .await;
        let a = check_at(Some(&server.uri()), Product::Cli).await;
        match asset_name(
            Product::Cli,
            "99.0.0",
            std::env::consts::OS,
            std::env::consts::ARCH,
        ) {
            Some(name) => {
                let a = a.unwrap().unwrap();
                assert_eq!(a.version, "99.0.0");
                assert!(
                    a.asset
                        .url
                        .ends_with(&format!("/releases/download/v99.0.0/{name}"))
                );
                assert!(a.sums.is_some());
            }
            None => assert!(a.is_err()),
        }
    }

    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn release(
        server: &MockServer,
        tag: &str,
        payload: &[u8],
        sums_hash: &str,
    ) -> Option<String> {
        let name = asset_name(
            Product::Cli,
            tag.trim_start_matches('v'),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )?;
        let base = server.uri();
        Mock::given(method("GET"))
            .and(path(format!("/repos/{REPO}/releases/latest")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "tag_name": tag,
                "assets": [
                    {"name": name, "browser_download_url": format!("{base}/dl/{name}")},
                    {"name": "SHA256SUMS", "browser_download_url": format!("{base}/dl/SHA256SUMS")},
                ]
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/dl/{name}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.to_vec()))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/dl/SHA256SUMS"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(format!("{sums_hash}  {name}\n")),
            )
            .mount(server)
            .await;
        Some(name)
    }

    #[tokio::test]
    async fn a_newer_release_is_found_downloaded_and_verified() {
        let server = MockServer::start().await;
        let payload = b"installer bytes";
        let hash = sha256_hex(payload);
        if release(&server, "v99.0.0", payload, &hash).await.is_none() {
            return; // no installer exists for this system
        }
        let found = check_at(Some(&server.uri()), Product::Cli)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.version, "99.0.0");
        let file = download(&found).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), payload);
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[tokio::test]
    async fn a_download_that_does_not_match_its_checksum_is_refused() {
        let server = MockServer::start().await;
        let bad = "0".repeat(64);
        if release(&server, "v99.0.1", b"tampered", &bad)
            .await
            .is_none()
        {
            return;
        }
        let found = check_at(Some(&server.uri()), Product::Cli)
            .await
            .unwrap()
            .unwrap();
        let err = download(&found).await.unwrap_err().to_string();
        assert!(err.contains("does not match its checksum"), "{err}");
    }

    #[tokio::test]
    async fn an_older_or_equal_release_means_nothing_to_do() {
        let server = MockServer::start().await;
        let hash = "0".repeat(64);
        if release(&server, "v0.0.1", b"x", &hash).await.is_none() {
            return;
        }
        assert!(
            check_at(Some(&server.uri()), Product::Cli)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn no_published_release_is_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/repos/{REPO}/releases/latest")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(
            check_at(Some(&server.uri()), Product::Cli)
                .await
                .unwrap()
                .is_none()
        );
    }
}
