// SPDX-License-Identifier: GPL-3.0-or-later

//! Local publisher imports and QQL runtime release construction.
use crate::{
    number,
    provider::{string, Client, Filter},
    search,
    store::{hash, Asset, Inventory, Optional, Pack},
    token,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn save(root: &Path, path: String, data: &[u8]) -> Result<Asset> {
    let file = root.join(&path);
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, data)?;
    Ok(Asset::new(path, data))
}

fn rows(bytes: &[u8], meta: &mut Value) -> Result<Vec<Value>> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(bytes);
    let mut records = reader.records();
    let first = records.next().context("Missing publisher notice")??;
    let notice = first.get(0).context("Missing publisher notice")?;
    let version = string(meta, "version")?;
    ensure!(
        notice.contains(&format!("(v{version})")) || notice.contains(&format!("(v{version}-")),
        "Export version mismatch"
    );
    meta["notice"] = notice.into();
    meta["export_sha256"] = hash(bytes).into();
    let header = records.next().context("Missing CSV header")??;
    let mut result = Vec::new();
    for row in records {
        let row = row?;
        ensure!(row.len() == header.len(), "Invalid CSV row");
        result.push(Value::Object(
            header
                .iter()
                .zip(row.iter())
                .map(|(k, v)| (k.to_owned(), v.into()))
                .collect(),
        ));
    }
    ensure!(!result.is_empty(), "Empty export");
    Ok(result)
}

pub fn quran(root: &Path, mut meta: Value, bytes: &[u8]) -> Result<Pack> {
    let records = rows(bytes, &mut meta)?;
    meta.as_object_mut().unwrap().remove("audio_path");
    let id = string(&meta, "id")?;
    let key = token(id.strip_prefix("quranenc/").context("Expected QuranEnc")?)?;
    ensure!(
        string(&meta, "notice")?
            .lines()
            .any(|line| line == format!("# Translation ID: {key}")),
        "Wrong edition in export"
    );
    let coords: Vec<_> = qql::Quran::all_coordinates().collect();
    ensure!(records.len() == coords.len(), "Incomplete Quran export");
    let mut chapters: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    let mut index = search::Index::default();
    let mut pack = Pack::default();
    for (i, (v, (s, a))) in records.iter().zip(coords).enumerate() {
        ensure!(
            number(&v["id"])? == i as u32 + 1
                && number(&v["sura"])? == s
                && number(&v["aya"])? == a,
            "Invalid Quran coordinate at {}",
            i + 1
        );
        let text = string(v, "translation")?;
        index.add(text);
        chapters.entry(s).or_default().push(json!({"text":text,"notes":v["footnotes"].as_str().context("Missing notes column")?,"provider_arabic":null}));
    }
    for (s, verses) in chapters {
        pack.assets.push(save(
            root,
            format!("{id}/chapters/{s}.json"),
            &serde_json::to_vec(&verses)?,
        )?);
    }
    if let Some(spec) = search::spec(string(&meta, "language")?, &pack.assets) {
        index.spec = spec.clone();
        pack.assets.push(save(
            root,
            format!("{id}/index.json"),
            &serde_json::to_vec(&index)?,
        )?);
        meta["index"] = spec;
    }
    pack.meta = meta;
    Ok(pack)
}

pub fn hadith(root: &Path, mut meta: Value, bytes: &[u8], categories: &Value) -> Result<Pack> {
    let records = rows(bytes, &mut meta)?;
    let lang = token(string(&meta, "language")?)?;
    let id = format!("hadeethenc/{lang}");
    for category in categories.as_array().context("Missing categories")? {
        number(&category["id"])?;
    }
    let mut ids = BTreeSet::new();
    let mut assets = vec![save(
        root,
        format!("{id}/categories.json"),
        &serde_json::to_vec(categories)?,
    )?];
    for mut item in records {
        let n = number(&item["id"])?;
        ensure!(
            ids.insert(n) && item["lang"] == lang,
            "Duplicate ID or incorrect hadith language"
        );
        for (dst, src) in [
            ("arabic", "hadith_text_ar"),
            ("translation", "hadith_text"),
            ("attribution", "takhrij"),
        ] {
            item[dst] = item
                .as_object_mut()
                .unwrap()
                .remove(src)
                .context("Missing hadith field")?;
        }
        string(&item, "translation")?;
        ensure!(
            item["grade"].is_string()
                && item["explanation"].is_string()
                && item["arabic"].is_string(),
            "Invalid hadith record"
        );
        item["benefits"] = item["benefits"]
            .as_str()
            .context("Invalid benefits")?
            .split('\n')
            .collect::<Vec<_>>()
            .into();
        assets.push(save(
            root,
            format!("{id}/{n}.json"),
            &serde_json::to_vec(&item)?,
        )?);
    }
    Ok(Pack {
        meta,
        assets,
        ..Pack::default()
    })
}

pub fn link(url: &str, media: bool) -> Optional {
    Optional {
        path: format!("files/{}", hash(url.as_bytes())),
        url: url.into(),
        media,
    }
}

pub(crate) fn is_document(attachment: &Value) -> bool {
    matches!(
        attachment["extension_type"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "pdf" | "doc" | "docx" | "txt" | "rtf" | "odt" | "epub"
    )
}

async fn house(
    root: &Path,
    client: &Client,
    kind: &str,
    lang: &str,
    locales: &[String],
) -> Result<Pack> {
    let id = format!("islamhouse/{kind}/{lang}");
    let mut items = BTreeMap::<u32, BTreeMap<String, Value>>::new();
    let mut links = BTreeMap::new();
    for locale in locales {
        let mut filter = Filter {
            locale: locale.clone(),
            kind: kind.into(),
            language: lang.into(),
            per_page: 50,
            ..Filter::default()
        };
        loop {
            let result = client.items(&filter).await?;
            let pagination = &result["links"];
            ensure!(
                number(&pagination["current_page"])? == filter.page,
                "Invalid page"
            );
            let last = number(&pagination["pages_number"])?;
            for item in result["data"].as_array().context("Missing page")? {
                let n = number(&item["id"])?;
                items
                    .entry(n)
                    .or_default()
                    .insert(locale.clone(), item.clone());
                for a in item["attachments"].as_array().into_iter().flatten() {
                    let url = string(a, "url")?;
                    let media = !is_document(a);
                    links.insert(url.to_owned(), link(url, media));
                }
            }
            if filter.page >= last {
                break;
            }
            filter.page += 1;
        }
    }
    ensure!(!items.is_empty(), "No items for {id}");
    let asset = save(
        root,
        format!("{id}/items.json"),
        &serde_json::to_vec(&items)?,
    )?;
    let meta = json!({"id":id,"provider":"islamhouse","type":kind,"language":lang,"locales":locales,"credits":"IslamHouse","url":"https://islamhouse.com",
        "version":asset.sha256,"version_source":"metadata SHA-256","items_count":items.len()});
    Ok(Pack {
        meta,
        assets: vec![asset],
        optional: links.into_values().collect(),
        ..Pack::default()
    })
}

/// Publisher metadata only. An IslamHouse change requires a metadata refresh.
pub async fn describe(client: &Client, id: &str, locales: &[String]) -> Result<Value> {
    let parts: Vec<_> = id.split('/').collect();
    for p in &parts {
        token(p)?;
    }
    match parts.as_slice() {
        ["quranenc", _] => client
            .editions()
            .await?
            .into_iter()
            .find(|m| m["id"] == id)
            .context("Unknown edition"),
        ["hadeethenc", lang] => Ok(client.hadith_export(lang).await?),
        ["islamhouse", kind, lang] => {
            Filter {
                kind: kind.to_string(),
                language: lang.to_string(),
                ..Filter::default()
            }
            .check()?;
            for locale in locales {
                token(locale)?;
            }
            Ok(json!({"id":id,"locales":locales}))
        }
        _ => bail!("Unknown pack {id}. Configure QQL_RELEASE for runtime packs"),
    }
}

pub async fn import(root: &Path, client: &Client, id: &str, locales: &[String]) -> Result<Pack> {
    let parts: Vec<_> = id.split('/').collect();
    for p in &parts {
        token(p)?;
    }
    match parts.as_slice() {
        ["quranenc", _] => {
            let meta = describe(client, id, locales).await?;
            let url = string(&meta, "csv_url")?;
            ensure!(
                url.starts_with("https://quranenc.com/downloads/csv/"),
                "Invalid download host"
            );
            let bytes = client.download(url, 64 << 20).await?;
            quran(root, meta, &bytes)
        }
        ["hadeethenc", lang] => {
            let meta = client.hadith_export(lang).await?;
            let bytes = client
                .download(string(&meta, "csv_url")?, 256 << 20)
                .await?;
            let categories = client.categories(lang).await?;
            hadith(root, meta, &bytes, &categories)
        }
        ["islamhouse", kind, lang] => house(root, client, kind, lang, locales).await,
        _ => bail!("Unknown pack {id}. Configure QQL_RELEASE for runtime packs"),
    }
}

// Use only the files staged by scripts/package.sh. Catalogs and notices
// shared by OT and NT have the same relative path and digest.
pub fn runtime(src: &Path, root: &Path, inv: &mut Inventory) -> Result<()> {
    let registry = qql::Registry::with_defaults();
    let books: Value = serde_json::from_slice(&fs::read(src.join("bible/books.json"))?)?;
    let mut testaments = BTreeMap::new();
    for b in books["books"].as_array().context("Invalid Bible catalog")? {
        testaments.insert(string(b, "code")?, string(b, "testament")?);
    }
    let collections = [
        "bukhari",
        "muslim",
        "abudawud",
        "tirmidhi",
        "nasai",
        "ibnmajah",
        "malik",
        "nawawi40",
        "qudsi40",
        "shahwaliullah40",
        "darimi",
        "riyad_assalihin",
        "bulugh_almaram",
        "aladab_almufrad",
        "mishkat_almasabih",
        "shamail_muhammadiyah",
    ];
    let codes = [
        "B", "M", "AD", "T", "N", "IM", "MA", "NW", "QD", "SW", "DA", "RS", "BM", "AM", "MK", "SM",
    ];
    let mapping: BTreeMap<_, _> = collections.into_iter().zip(codes).collect();
    let mut packs = BTreeMap::<String, Pack>::new();
    for entry in walkdir::WalkDir::new(src).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .strip_prefix(src)?
            .to_str()
            .context("Invalid path")?
            .replace('\\', "/");
        if path.ends_with(".lock") || path.ends_with(".DS_Store") {
            continue;
        }
        let parts: Vec<_> = path.split('/').collect();
        let owners = match parts.as_slice() {
            ["quran", "chapters", _] | ["quran", "TANZIL-LICENSE.txt"] => vec!["Q".into()],
            ["hisnul-muslim", ..] => vec!["HM".into()],
            ["psalms", ..] => vec!["PS".into()],
            ["torah", ..] => vec!["TO".into()],
            ["bible", _] => vec!["OT".into(), "NT".into()],
            ["bible", book, _] => vec![testaments
                .get(book)
                .context("Unknown Bible book")?
                .to_string()],
            ["hadith", "ATTRIBUTION.md"] => codes.iter().map(|s| s.to_string()).collect(),
            ["hadith", name, ..] => vec![mapping
                .get(name)
                .context("Unknown hadith collection")?
                .to_string()],
            ["numbering" | "canonical", name] => vec![name.trim_end_matches(".json").into()],
            ["vectors", name] => vec![format!("{}-vector", name.trim_end_matches(".qv"))],
            ["fulltext", code, _] => vec![format!("{code}-fulltext")],
            _ => continue,
        };
        let asset = save(root, path, &fs::read(entry.path())?)?;
        for owner in owners {
            packs.entry(owner).or_default().assets.push(asset.clone());
        }
    }
    packs.entry("BI".into()).or_default().dependencies = vec!["qql/OT".into(), "qql/NT".into()];
    for code in registry.codes() {
        ensure!(packs.contains_key(code), "Missing runtime source {code}");
    }
    let digests: BTreeMap<_, _> = packs
        .iter()
        .filter(|(k, _)| !k.contains('-'))
        .map(|(k, v)| (k.clone(), crate::store::runtime_digest(v)))
        .collect();
    for (name, pack) in &mut packs {
        let code = name.split('-').next().unwrap();
        let id = format!("qql/{name}");
        let source = registry.get(code).context("Unknown source")?;
        pack.meta = json!({"id":id,"provider":"qql","version":inv.release,"credits":source.name(),"language":"mul","url":"https://github.com/mazhar266/QQ-Lang","role":name.split('-').nth(1).unwrap_or("text")});
        if let Some((_, role)) = name.split_once('-') {
            let (format, analyzer) = if role == "vector" {
                ("QQLVEC1", "qql-hashed")
            } else {
                ("tantivy-0.22", "qql-fold-en_stem")
            };
            let codes = if code == "BI" {
                vec!["OT", "NT"]
            } else {
                vec![code]
            };
            let texts: BTreeMap<_, _> = codes
                .into_iter()
                .map(|c| (format!("qql/{c}"), &digests[c]))
                .collect();
            pack.meta["index"] = json!({"format":format,"analyzer":analyzer,"texts":texts});
        }
    }
    for (name, pack) in packs {
        inv.packs.insert(format!("qql/{name}"), pack);
    }
    Ok(())
}

pub async fn mirror(
    client: &Client,
    root: &Path,
    pack: &mut Pack,
    attachments: bool,
    media: bool,
    selected: &[String],
) -> Result<()> {
    ensure!(
        !media,
        "Publisher media is only available from the source site"
    );
    for optional in &pack.optional {
        let requested = selected.contains(&optional.path);
        ensure!(
            !optional.media || !requested,
            "Publisher media is only available from the source site: {}",
            optional.path
        );
        if optional.media || !(attachments || requested) {
            continue;
        }
        if pack.assets.iter().any(|a| a.path == optional.path) {
            continue;
        }
        let url = reqwest::Url::parse(&optional.url)?;
        let host = url.host_str().unwrap_or_default();
        ensure!(
            url.scheme() == "https"
                && url.port().is_none()
                && host.ends_with(".islamhouse.com")
                && host != "api3.islamhouse.com",
            "Attachment unavailable offline: {}",
            optional.path
        );
        let path = root.join(&optional.path);
        let bytes = if path.exists() {
            fs::read(path)?
        } else {
            client.download(&optional.url, 512 << 20).await?
        };
        ensure!(!bytes.is_empty(), "Empty attachment");
        pack.assets.push(save(root, optional.path.clone(), &bytes)?);
    }
    Ok(())
}
