// SPDX-License-Identifier: GPL-3.0-or-later

//! An inventory is relative to an immutable release directory. Each activation
//! creates a complete tree, then swaps a small pointer. Open readers pin a tree.
use crate::Client;
use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}
pub fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}

pub fn is_publisher_pack(id: &str) -> bool {
    matches!(
        id.split_once('/').map(|(provider, _)| provider),
        Some("quranenc" | "hadeethenc" | "islamhouse")
    )
}
impl Asset {
    pub fn new(path: String, b: &[u8]) -> Self {
        Self {
            path,
            bytes: b.len() as u64,
            sha256: hash(b),
        }
    }
    pub fn verify(&self, path: &Path) -> bool {
        File::open(path)
            .and_then(|mut file| {
                let mut digest = Sha256::new();
                let size = std::io::copy(&mut file, &mut digest)?;
                Ok(size == self.bytes && format!("{:x}", digest.finalize()) == self.sha256)
            })
            .unwrap_or(false)
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Pack {
    pub meta: Value,
    #[serde(default)]
    pub dependencies: Vec<String>,
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub optional: Vec<Optional>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Optional {
    pub url: String,
    pub media: bool,
    pub path: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
pub struct Inventory {
    pub release: String,
    pub reader: u32,
    pub packs: BTreeMap<String, Pack>,
    #[serde(default)]
    pub selected: BTreeSet<String>,
}

fn valid_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    })
}
// Shared indexes bind to the text of both testaments. Index-only preloads
// retain these digests even when neither text has been selected yet.
pub fn runtime_digest(pack: &Pack) -> String {
    hash(serde_json::to_string(&pack.assets).unwrap().as_bytes())
}

impl Inventory {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.reader == 1 && !self.release.is_empty(),
            "Incompatible data release"
        );
        let mut files = BTreeMap::new();
        for (id, p) in &self.packs {
            ensure!(
                valid_path(id) && p.meta["id"] == *id && !p.meta["version"].is_null(),
                "Invalid pack {id}"
            );
            for dep in &p.dependencies {
                ensure!(self.packs.contains_key(dep), "Missing dependency {dep}");
            }
            for a in &p.assets {
                ensure!(
                    valid_path(&a.path)
                        && a.path.contains('/')
                        && a.sha256.len() == 64
                        && a.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                    "Invalid asset in {id}"
                );
                if let Some(other) = files.insert(&a.path, a) {
                    ensure!(other == a, "Conflicting asset {}", a.path);
                }
            }
            for a in &p.optional {
                ensure!(
                    valid_path(&a.path) && a.path.starts_with("files/"),
                    "Invalid optional file"
                );
            }
            if p.meta["provider"] == "qql" && p.meta["role"] != "text" {
                let spec = &p.meta["index"];
                ensure!(
                    matches!(spec["format"].as_str(), Some("QQLVEC1" | "tantivy-0.22")),
                    "Unsupported runtime index"
                );
                for (text, expected) in spec["texts"].as_object().context("Missing text digests")? {
                    if let Some(pack) = self.packs.get(text) {
                        ensure!(
                            *expected == runtime_digest(pack),
                            "Index {id} does not match {text}"
                        );
                    }
                }
            }
            if p.meta["provider"] == "quranenc" {
                let names: BTreeSet<_> = p.assets.iter().map(|a| a.path.as_str()).collect();
                ensure!(
                    (1..=114).all(|s| names.contains(format!("{id}/chapters/{s}.json").as_str())),
                    "Incomplete edition {id}"
                );
                if !p.meta["index"].is_null() {
                    let language = p.meta["language"]
                        .as_str()
                        .context("Missing edition language")?;
                    ensure!(
                        crate::search::spec(language, &p.assets).as_ref() == Some(&p.meta["index"])
                            && names.contains(format!("{id}/index.json").as_str()),
                        "Mismatched edition index"
                    );
                }
            }
        }
        Ok(())
    }

    pub fn resolve(&self, roots: &BTreeSet<String>) -> Result<Self> {
        let mut result = Self {
            reader: 1,
            release: self.release.clone(),
            selected: roots.clone(),
            ..Self::default()
        };
        let mut pending: Vec<_> = roots.iter().collect();
        while let Some(id) = pending.pop() {
            if result.packs.contains_key(id) {
                continue;
            }
            let pack = self
                .packs
                .get(id)
                .with_context(|| format!("Unknown pack {id}"))?;
            pending.extend(&pack.dependencies);
            result.packs.insert(id.clone(), pack.clone());
        }
        result.validate()?;
        Ok(result)
    }

    pub fn files(&self) -> BTreeMap<&str, &Asset> {
        self.packs
            .values()
            .flat_map(|p| &p.assets)
            .map(|a| (a.path.as_str(), a))
            .collect()
    }
    pub fn preload(&self, selectors: &str) -> Result<BTreeSet<String>> {
        let mut ids = BTreeSet::new();
        for selector in selectors.split(',').map(str::trim) {
            if selector.eq_ignore_ascii_case("all") {
                ids.extend(
                    self.packs
                        .keys()
                        .filter(|id| id.starts_with("qql/"))
                        .cloned(),
                );
                continue;
            }
            let upper = selector.to_ascii_uppercase();
            let (code, kind) = if let Some(c) = upper.strip_suffix("-FULL") {
                (c, "full")
            } else if let Some(c) = upper.strip_suffix('*') {
                (c, "vector")
            } else if let Some(c) = upper.strip_suffix('?') {
                (c, "fulltext")
            } else {
                (upper.as_str(), "text")
            };
            let text = format!("qql/{code}");
            ensure!(
                !code.is_empty() && self.packs.contains_key(&text),
                "Unknown source: {selector}"
            );
            if matches!(kind, "text" | "full") {
                ids.insert(text);
            }
            let index = if matches!(code, "NT" | "OT") {
                "BI"
            } else {
                code
            };
            for role in ["vector", "fulltext"] {
                let id = format!("qql/{index}-{role}");
                if kind == role || kind == "full" && self.packs.contains_key(&id) {
                    ensure!(self.packs.contains_key(&id), "Unavailable index {selector}");
                    ids.insert(id);
                }
            }
        }
        ensure!(!ids.is_empty(), "No runtime packs in this release");
        Ok(ids)
    }
}

#[derive(Default)]
pub struct Snapshot {
    pub dir: PathBuf,
    pub inventory: Inventory,
    _lease: Option<File>,
}
impl Snapshot {
    pub fn open(root: &Path) -> Result<Self> {
        if !root.join("current").exists() {
            return Ok(Self::default());
        }
        for _ in 0..3 {
            let name = fs::read_to_string(root.join("current"))?;
            ensure!(
                name.starts_with("snapshot-") && !name.contains('/') && valid_path(&name),
                "Invalid snapshot name"
            );
            let dir = root.join(&name);
            let Ok(file) = File::open(dir.join("catalog.json")) else {
                continue;
            };
            FileExt::lock_shared(&file)?;
            if fs::read_to_string(root.join("current"))? != name {
                continue;
            }
            let inventory: Inventory = serde_json::from_reader(&file)?;
            inventory.validate()?;
            return Ok(Self {
                inventory,
                dir,
                _lease: Some(file),
            });
        }
        bail!("Could not pin installed snapshot")
    }
    pub fn read(&self, id: &str, path: &str) -> crate::Result<Value> {
        let pack = self
            .inventory
            .packs
            .get(id)
            .ok_or_else(|| crate::Error::Missing(id.into()))?;
        let asset = pack
            .assets
            .iter()
            .find(|f| f.path == path)
            .ok_or(crate::Error::Corrupt)?;
        let b = fs::read(self.dir.join(path)).map_err(|_| crate::Error::Corrupt)?;
        if hash(&b) != asset.sha256 {
            return Err(crate::Error::Corrupt);
        }
        serde_json::from_slice(&b).map_err(|_| crate::Error::Corrupt)
    }
}

pub struct Store {
    root: PathBuf,
    _lock: File,
    pub active: Snapshot,
}
impl Store {
    pub fn lock(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        let lock = File::create(root.join("writer.lock"))?;
        FileExt::lock_exclusive(&lock)?;
        let active = Snapshot::open(root)?;
        Ok(Self {
            root: root.into(),
            _lock: lock,
            active,
        })
    }
    fn cached(&self, asset: &Asset) -> Option<PathBuf> {
        let staged = self.root.join(".qql-resume").join(&asset.sha256);
        if asset.verify(&staged) {
            return Some(staged);
        }
        if self.active.dir.as_os_str().is_empty() {
            return None;
        }
        let path = self.active.dir.join(&asset.path);
        asset.verify(&path).then_some(path)
    }
    pub fn preview(&self, next: &Inventory) -> Result<Value> {
        next.validate()?;
        let mut unique = BTreeMap::new();
        for asset in next.files().values() {
            unique.insert(&asset.sha256, *asset);
        }
        let mut links = BTreeSet::new();
        for p in next.packs.values() {
            let paths: BTreeSet<_> = p.assets.iter().map(|a| &a.path).collect();
            for link in &p.optional {
                if !paths.contains(&link.path) {
                    links.insert(&link.url);
                }
            }
        }
        let missing: Vec<_> = unique
            .values()
            .filter(|a| self.cached(a).is_none())
            .collect();
        Ok(
            json!({"release":next.release,"packs":next.packs.len(),"files":unique.len(),
            "transfer_bytes":missing.iter().map(|a|a.bytes).sum::<u64>(),
            "installed_bytes":unique.values().map(|a|a.bytes).sum::<u64>(),
            "free_bytes":fs2::available_space(&self.root)?,"unknown_size":links.len(),"online_only":links}),
        )
    }

    pub async fn activate(self, next: Inventory, source: &str, client: &Client) -> Result<()> {
        self.activate_with_imports(next, source, None, client).await
    }

    pub async fn activate_with_imports(
        self,
        next: Inventory,
        source: &str,
        imports: Option<&Path>,
        client: &Client,
    ) -> Result<()> {
        next.validate()?;
        if next == self.active.inventory
            && next
                .files()
                .values()
                .all(|a| a.verify(&self.active.dir.join(&a.path)))
        {
            return Ok(());
        }
        let resume = self.root.join(".qql-resume");
        fs::create_dir_all(&resume)?;
        let stage = tempfile::Builder::new()
            .prefix("snapshot-qql-")
            .tempdir_in(&self.root)?;
        fs::write(stage.path().join(".qql-snapshot"), b"1")?;
        let mut objects = BTreeMap::new();
        for (path, asset) in next.files() {
            let dest = stage.path().join(path);
            fs::create_dir_all(dest.parent().unwrap())?;
            if let Some(existing) = objects.get(&asset.sha256) {
                fs::hard_link(existing, &dest)?;
                continue;
            }
            let src = if let Some(file) = self.cached(asset) {
                file
            } else {
                let bytes =
                    if let Some(file) = imports.map(|dir| dir.join(path)).filter(|p| p.is_file()) {
                        fs::read(file)?
                    } else {
                        fetch(source, path, client, asset.bytes.try_into()?)
                            .await
                            .with_context(|| format!("Cannot load {path}"))?
                    };
                ensure!(
                    bytes.len() as u64 == asset.bytes && hash(&bytes) == asset.sha256,
                    "Integrity check failed: {path}"
                );
                let file = resume.join(&asset.sha256);
                atomic(&file, &bytes)?;
                file
            };
            fs::hard_link(src, &dest)?;
            objects.insert(&asset.sha256, dest);
        }
        atomic(
            &stage.path().join("catalog.json"),
            &serde_json::to_vec(&next)?,
        )?;
        let dir = stage.keep();
        atomic(
            &self.root.join("current"),
            dir.file_name().unwrap().as_encoded_bytes(),
        )?;
        drop(self.active);
        // Keep snapshots in use by API workers. Reclaim them after restart.
        for entry in fs::read_dir(&self.root)?.flatten() {
            let old = entry.path();
            if old != dir
                && entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("snapshot-qql-")
                && old.join(".qql-snapshot").is_file()
            {
                if let Ok(lease) = File::open(old.join("catalog.json")) {
                    if FileExt::try_lock_exclusive(&lease).is_err() {
                        continue;
                    }
                }
                let _ = fs::remove_dir_all(old);
            }
        }
        for entry in fs::read_dir(&resume)?.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(resume);
        Ok(())
    }
}
pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}
async fn fetch(base: &str, path: &str, client: &Client, limit: usize) -> Result<Vec<u8>> {
    if base.starts_with("https://") || base.starts_with("http://127.0.0.1:") {
        Ok(client
            .download(&format!("{}/{path}", base.trim_end_matches('/')), limit)
            .await?)
    } else {
        ensure!(!base.is_empty(), "No release configured for {path}");
        Ok(fs::read(Path::new(base).join(path))?)
    }
}
pub async fn catalog(base: &str, client: &Client) -> Result<Inventory> {
    let inv: Inventory =
        serde_json::from_slice(&fetch(base, "catalog.json", client, 64 << 20).await?)?;
    let restricted = |provider: &str| matches!(provider, "quranenc" | "hadeethenc" | "islamhouse");
    ensure!(
        !inv.packs.iter().any(|(id, pack)| {
            is_publisher_pack(id) || pack.meta["provider"].as_str().is_some_and(restricted)
                || pack.assets.iter().any(|asset| is_publisher_pack(&asset.path))
        }),
        "Release contains publisher content. Install publisher packs directly with qql data install"
    );
    inv.validate()?;
    Ok(inv)
}
