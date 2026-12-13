// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{
    build, provider::hadith_record, search, store::Snapshot, token, Client, Error, Filter, Mode,
    Page, Result,
};
use qql::{MatchKind, Quran};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    pub q: String,
    pub editions: Vec<String>,
    #[serde(default)]
    pub mode: Mode,
}

#[derive(Clone)]
pub struct Library {
    pub client: Client,
    pub snapshot: Arc<Snapshot>,
    pub builtin_quran: bool,
}

impl Library {
    pub async fn catalog(
        &self,
        provider: &str,
        lang: &str,
        locale: &str,
        page: Page,
        mode: Mode,
    ) -> Result<Value> {
        page.check()?;
        if !lang.is_empty() {
            token(lang)?;
        }
        let inventory = &self.snapshot.inventory;
        let mut entries = if mode == Mode::Live {
            match provider {
                "quranenc" => self.client.editions().await?,
                "hadeethenc" => self.client.languages().await?,
                "islamhouse" => {
                    self.client
                        .types(locale, if lang.is_empty() { "showall" } else { lang })
                        .await?
                }
                _ => return Err(Error::Unsupported("Select a live provider")),
            }
        } else if mode == Mode::Local {
            inventory.packs.values().map(|p| p.meta.clone()).collect()
        } else {
            return Err(Error::Unsupported("Select live or local catalog"));
        };
        entries.retain(|v| {
            (provider.is_empty() || v["provider"] == provider)
                && (lang.is_empty() || v["language"] == lang)
        });
        for v in &mut entries {
            let pack = v["id"].as_str().and_then(|id| inventory.packs.get(id));
            let edition = v["provider"] == "quranenc";
            v["installed_version"] = pack.map(|p| p.meta["version"].clone()).into();
            v["installed_bytes"] = pack
                .map(|p| p.assets.iter().map(|a| a.bytes).sum::<u64>())
                .into();
            v["update_available"] = pack
                .and_then(|p| {
                    v["version"]
                        .as_str()
                        .map(|version| p.meta["version"] != version)
                })
                .into();
            v["capabilities"] = json!({"live_lookup":v["provider"]!="qql","provider_search":v["provider"]=="hadeethenc",
                "server_installed":pack.is_some(),"device_download":pack.is_some() || !v["csv_url"].is_null() || v["provider"]=="hadeethenc",
                "qql_search":pack.is_some() && (edition || v["provider"]=="qql" && v["role"]=="text"),
                "ranked":pack.is_some_and(|p|!p.meta["index"].is_null()),"installed_files":pack.map(|p|p.assets.len())});
        }
        let mut result = page.slice(&entries);
        result["release"] = inventory.release.clone().into();
        Ok(result)
    }

    fn local(&self, id: &str, mode: Mode) -> Result<bool> {
        if mode == Mode::Live {
            return Ok(false);
        }
        if self.snapshot.inventory.packs.contains_key(id) {
            return Ok(true);
        }
        if mode == Mode::Auto {
            return Ok(false);
        }
        Err(Error::Missing(id.into()))
    }

    pub async fn read(&self, request: Read) -> Result<Value> {
        let Read { q, editions, mode } = request;
        if !self.builtin_quran {
            return Err(Error::Unsupported("Q is a custom source"));
        }
        if !(1..=4).contains(&editions.len())
            || editions.iter().collect::<BTreeSet<_>>().len() != editions.len()
        {
            return Err(Error::Invalid("Select 1..4 distinct editions"));
        }
        let parsed = qql::parse(&q)?;
        let [reference] = parsed.references.as_slice() else {
            return Err(Error::Invalid("Expected one Quran reference"));
        };
        let coords = Quran::coordinates(reference)?;
        for id in &editions {
            token(
                id.strip_prefix("quranenc/")
                    .ok_or(Error::Invalid("Expected quranenc/key"))?,
            )?;
        }
        if let Some(search) = &reference.search {
            if mode != Mode::Local || editions.len() != 1 || search.kind == MatchKind::Similar {
                return Err(Error::Unsupported(
                    "Search one installed edition in local mode using exact or full-text search",
                ));
            }
            let lib = self.clone();
            let search = search.clone();
            return tokio::task::spawn_blocking(move || lib.search(&editions[0], &search, &coords))
                .await
                .map_err(|_| Error::Corrupt)?;
        }
        let s = coords[0].0;
        if coords.iter().any(|&(n, _)| n != s) {
            return Err(Error::Invalid("Read one surah at a time"));
        }
        let local = editions
            .iter()
            .map(|id| self.local(id, mode))
            .collect::<Result<Vec<_>>>()?;
        let catalog = if local.contains(&false) {
            self.client.editions().await?
        } else {
            vec![]
        };
        if editions
            .iter()
            .zip(&local)
            .any(|(id, installed)| !installed && !catalog.iter().any(|m| m["id"] == *id))
        {
            return Err(Error::Unavailable);
        }
        let mut passages: Vec<_> = coords.iter().map(|&(s, a)| passage(s, a)).collect();
        for (id, installed) in editions.iter().zip(local) {
            let single = coords.len() == 1;
            let (meta, rows) = if installed {
                let snap = self.snapshot.clone();
                let path = format!("{id}/chapters/{s}.json");
                let pack = id.clone();
                let rows = tokio::task::spawn_blocking(move || snap.read(&pack, &path))
                    .await
                    .map_err(|_| Error::Corrupt)??;
                (&self.snapshot.inventory.packs[id].meta, rows)
            } else {
                let meta = catalog
                    .iter()
                    .find(|m| m["id"] == *id)
                    .ok_or(Error::Unavailable)?;
                let rows = self
                    .client
                    .verses(&id["quranenc/".len()..], s, single.then_some(coords[0].1))
                    .await?;
                (meta, Value::Array(rows))
            };
            for (p, &(_, a)) in passages.iter_mut().zip(&coords) {
                let i = if single && !installed {
                    0
                } else {
                    (a - 1) as usize
                };
                let row = rows.get(i).ok_or(if installed {
                    Error::Corrupt
                } else {
                    Error::Upstream
                })?;
                add_translation(p, meta, row, installed, s, a)?;
                if installed {
                    let t = p["translations"]
                        .as_array_mut()
                        .unwrap()
                        .last_mut()
                        .unwrap();
                    if let Some(url) = t["audio_url"].as_str() {
                        let path = build::link(url, true).path;
                        if self.snapshot.inventory.packs[id]
                            .assets
                            .iter()
                            .any(|a| a.path == path)
                        {
                            t["audio_asset"] = path.into();
                        }
                    }
                }
            }
        }
        Ok(json!({"query":q,"passages":passages}))
    }

    fn search(&self, id: &str, search: &qql::Search, scope: &[(u32, u32)]) -> Result<Value> {
        self.local(id, Mode::Local)?;
        let pack = &self.snapshot.inventory.packs[id];
        let meta = &pack.meta;
        let limit = search.limit.unwrap_or(if search.kind == MatchKind::Exact {
            286
        } else {
            10
        }) as usize;
        if limit > 286 || search.term.len() > 512 {
            return Err(Error::Invalid("Search limit exceeded"));
        }
        let scores = if search.kind == MatchKind::FullText {
            let expected = search::spec(
                meta["language"].as_str().ok_or(Error::Corrupt)?,
                &pack.assets,
            )
            .filter(|spec| spec == &meta["index"])
            .ok_or(Error::Unsupported("No compatible edition index"))?;
            let index: search::Index =
                serde_json::from_value(self.snapshot.read(id, &format!("{id}/index.json"))?)
                    .map_err(|_| Error::Corrupt)?;
            Some(index.scores(&search.term, &expected)?)
        } else {
            None
        };
        let needle = qql::Needle::new(&search.term);
        let scope: BTreeSet<_> = scope.iter().collect();
        let mut chapter = 0;
        let mut rows = Value::Null;
        let mut hits = Vec::new();
        for (i, (s, a)) in qql::Quran::all_coordinates().enumerate() {
            if !scope.contains(&(s, a)) {
                continue;
            }
            let score = scores.as_ref().and_then(|m| m.get(&i));
            if scores.is_some() && score.is_none() {
                continue;
            }
            if chapter != s {
                rows = self.snapshot.read(id, &format!("{id}/chapters/{s}.json"))?;
                chapter = s;
            }
            let row = &rows[a as usize - 1];
            if score.is_none() && !needle.found_in(row["text"].as_str().ok_or(Error::Corrupt)?) {
                continue;
            }
            let mut item = passage(s, a);
            add_translation(&mut item, meta, row, true, s, a)?;
            if let Some(&v) = score {
                item["score"] = v.into();
            }
            hits.push(item);
        }
        if scores.is_some() {
            hits.sort_by(|a, b| {
                b["score"]
                    .as_f64()
                    .partial_cmp(&a["score"].as_f64())
                    .unwrap()
            });
        }
        let total = hits.len();
        hits.truncate(limit);
        Ok(json!({"ranked":scores.is_some(),"total":total,"passages":hits}))
    }

    pub async fn categories(&self, lang: &str, mode: Mode, page: Page) -> Result<Value> {
        page.check()?;
        let id = format!("hadeethenc/{}", token(lang)?);
        let rows = if self.local(&id, mode)? {
            let snap = self.snapshot.clone();
            tokio::task::spawn_blocking(move || snap.read(&id, &format!("{id}/categories.json")))
                .await
                .map_err(|_| Error::Corrupt)??
        } else {
            self.client.categories(lang).await?
        };
        Ok(page.slice(rows.as_array().ok_or(Error::Corrupt)?))
    }

    pub async fn hadith(&self, lang: &str, n: u32, mode: Mode) -> Result<Value> {
        let id = format!("hadeethenc/{}", token(lang)?);
        if n == 0 {
            return Err(Error::Invalid("Expected a positive hadith ID"));
        }
        if !self.local(&id, mode)? {
            return self.client.hadith(lang, n).await;
        }
        let snap = self.snapshot.clone();
        tokio::task::spawn_blocking(move || {
            let path = format!("{id}/{n}.json");
            let pack = &snap.inventory.packs[&id];
            if !pack.assets.iter().any(|a| a.path == path) {
                return Err(Error::Unavailable);
            }
            Ok(hadith_record(
                snap.read(&id, &path)?,
                &pack.meta,
                n,
                "local",
            ))
        })
        .await
        .map_err(|_| Error::Corrupt)?
    }

    pub async fn items(&self, f: Filter, detail: Option<u32>) -> Result<Value> {
        let page = f.check()?;
        if detail == Some(0) {
            return Err(Error::Invalid("Expected a positive item ID"));
        }
        let matches: Vec<_> = self
            .snapshot
            .inventory
            .packs
            .iter()
            .filter(|(_, p)| {
                p.meta["provider"] == "islamhouse"
                    && (f.kind == "showall" || p.meta["type"] == f.kind)
                    && (f.language == "showall" || p.meta["language"] == f.language)
                    && p.meta["locales"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|l| l == &f.locale))
            })
            .map(|(id, _)| id.clone())
            .collect();
        if f.mode == Mode::Live || f.mode == Mode::Auto && matches.is_empty() {
            return match detail {
                Some(n) => self.client.item(&f.locale, n).await,
                None => self.client.items(&f).await,
            };
        }
        if matches.is_empty() {
            return Err(Error::Missing(format!(
                "islamhouse/{}/{}",
                f.kind, f.language
            )));
        }
        if f.topic.is_some() {
            return Err(Error::Unsupported("Topic browsing requires live mode"));
        }
        let snap = self.snapshot.clone();
        tokio::task::spawn_blocking(move || {
            let mut items = BTreeMap::new();
            for id in matches {
                let data = snap.read(&id, &format!("{id}/items.json"))?;
                for record in data.as_object().ok_or(Error::Corrupt)?.values() {
                    let Some(mut item) = record.get(&f.locale).cloned() else {
                        continue;
                    };
                    let n = crate::number(&item["id"])?;
                    if detail.is_some_and(|d| d != n) {
                        continue;
                    }
                    if let Some(author) = f.author {
                        if !item["prepared_by"].as_array().is_some_and(|a| {
                            a.iter()
                                .any(|v| crate::number(&v["id"]).ok() == Some(author))
                        }) {
                            continue;
                        }
                    }
                    item["locale"] = f.locale.clone().into();
                    item["provider"] = "islamhouse".into();
                    for file in item["attachments"].as_array_mut().into_iter().flatten() {
                        if let Some(url) = file["url"].as_str() {
                            let path = build::link(url, false).path;
                            file["offline"] = snap.inventory.packs[&id]
                                .assets
                                .iter()
                                .any(|a| a.path == path && a.verify(&snap.dir.join(&path)))
                                .into();
                            file["asset"] = path.into();
                        }
                    }
                    if detail.is_some() {
                        return Ok(item);
                    }
                    items.insert(n, item);
                }
            }
            if detail.is_some() {
                return Err(Error::Unavailable);
            }
            Ok(page.slice(&items.into_values().collect::<Vec<_>>()))
        })
        .await
        .map_err(|_| Error::Corrupt)?
    }
}

fn passage(s: u32, a: u32) -> Value {
    json!({"reference":format!("Q:{s}:{a}"),"surah":s,"ayah":a,"translations":[]})
}
fn add_translation(
    p: &mut Value,
    meta: &Value,
    row: &Value,
    local: bool,
    s: u32,
    a: u32,
) -> Result<()> {
    let mut translation = row.clone();
    if !translation["text"].is_string() {
        return Err(Error::Corrupt);
    }
    for field in [
        "provider",
        "language",
        "direction",
        "version",
        "version_source",
        "url",
        "credits",
        "description",
        "notice",
    ] {
        translation[field] = meta[field].clone();
    }
    translation["edition"] = meta["id"].clone();
    translation["mode"] = if local { "local" } else { "live" }.into();
    if let Some(base) = meta["audio_path"].as_str() {
        translation["audio_url"] = format!("{base}{s:03}{a:03}.mp3").into();
    }
    p["translations"].as_array_mut().unwrap().push(translation);
    Ok(())
}
