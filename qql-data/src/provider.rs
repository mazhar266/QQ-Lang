// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{number, token, Error, Result};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

const QURAN: &str = "https://quranenc.com/api/v1";
const HADITH: &str = "https://hadeethenc.com/api/v1";
const HOUSE: &str = "https://api3.islamhouse.com/v3";
// Public key from the IslamHouse developer guide. Operators can override it.
const PUBLIC_HOUSE_KEY: &str = "paV29H2gm56kvLP";
pub(crate) const QURAN_SOURCE: &str = "Source: QuranEnc.com";
const HADITH_SOURCE: &str = "Source: HadeethEnc.com";
const RESPONSE_LIMIT: usize = 8 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Local,
    Live,
    Auto,
}

#[derive(Clone, Copy, Deserialize, Debug)]
#[serde(default)]
pub struct Page {
    pub page: u32,
    pub per_page: u32,
}
impl Default for Page {
    fn default() -> Self {
        Self {
            page: 1,
            per_page: 25,
        }
    }
}
impl Page {
    pub fn check(&self) -> Result<()> {
        if !(1..=50).contains(&self.per_page) || !(1..=100_000).contains(&self.page) {
            return Err(Error::Invalid("Expected a positive page and 1..50 results"));
        }
        Ok(())
    }
    pub fn slice(&self, items: &[Value]) -> Value {
        let start = ((self.page - 1) * self.per_page) as usize;
        json!({"page":self.page,"per_page":self.per_page,"total":items.len(),
            "data":items.iter().skip(start).take(self.per_page as usize).collect::<Vec<_>>()})
    }
}

#[derive(Clone, Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    #[serde(rename = "type")]
    pub kind: String,
    pub locale: String,
    pub language: String,
    pub author: Option<u32>,
    pub topic: Option<u32>,
    pub page: u32,
    pub per_page: u32,
    pub mode: Mode,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            kind: "showall".into(),
            locale: "en".into(),
            language: "showall".into(),
            author: None,
            topic: None,
            page: 1,
            per_page: 25,
            mode: Mode::Live,
        }
    }
}
impl Filter {
    pub fn check(&self) -> Result<Page> {
        token(&self.locale)?;
        token(&self.language)?;
        if !matches!(
            self.kind.as_str(),
            "showall"
                | "books"
                | "articles"
                | "audios"
                | "videos"
                | "fatwa"
                | "cards"
                | "favorites"
                | "quran"
        ) || self.author.zip(self.topic).is_some()
            || self.author.or(self.topic) == Some(0)
        {
            return Err(Error::Invalid(
                "Expected a content type and at most one author or topic ID",
            ));
        }
        let page = Page {
            page: self.page,
            per_page: self.per_page,
        };
        page.check()?;
        Ok(page)
    }
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    slots: Arc<Semaphore>,
    key: Option<String>,
    #[cfg(feature = "mock")]
    mock: Option<String>,
}
impl Client {
    pub fn new(key: Option<String>) -> Self {
        Self {
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("HTTP client"),
            slots: Arc::new(Semaphore::new(8)),
            key,
            #[cfg(feature = "mock")]
            mock: None,
        }
    }

    #[cfg(feature = "mock")]
    pub fn mock(port: u16) -> Self {
        Self {
            mock: Some(format!("http://127.0.0.1:{port}")),
            ..Self::new(Some("test-key".into()))
        }
    }

    // Never propagate reqwest errors: they contain keyed paths or search terms.
    async fn request(
        &self,
        url: &str,
        params: &[(&str, &str)],
        bulk: bool,
    ) -> Result<reqwest::Response> {
        #[cfg(feature = "mock")]
        let url = if let Some(base) = &self.mock {
            format!(
                "{}{}",
                base,
                reqwest::Url::parse(url)
                    .map_err(|_| Error::Upstream)?
                    .path()
            )
        } else {
            url.to_owned()
        };
        let mut failure = Error::Upstream;
        for attempt in 0..=2 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
            }
            let response = self
                .http
                .get(url.to_string())
                .query(params)
                .timeout(Duration::from_secs(if bulk { 180 } else { 12 }))
                .send()
                .await;
            let Ok(response) = response else { continue };
            match response.status() {
                StatusCode::NOT_FOUND => return Err(Error::Unavailable),
                StatusCode::TOO_MANY_REQUESTS => {
                    failure = Error::Throttled;
                    if response.headers().contains_key("retry-after") {
                        break;
                    }
                }
                status if status.is_server_error() => failure = Error::Upstream,
                status if status.is_success() || status.is_redirection() => return Ok(response),
                _ => return Err(Error::Upstream),
            }
        }
        Err(failure)
    }

    async fn get(&self, url: &str, params: &[(&str, &str)]) -> Result<Value> {
        let _permit = self.slots.try_acquire().map_err(|_| Error::Throttled)?;
        let response = self.request(url, params, false).await?;
        serde_json::from_slice(&body(response, RESPONSE_LIMIT).await?).map_err(|_| Error::Upstream)
    }

    pub(crate) async fn download(&self, url: &str, limit: usize) -> Result<Vec<u8>> {
        let _permit = self.slots.try_acquire().map_err(|_| Error::Throttled)?;
        body(self.request(url, &[], true).await?, limit).await
    }

    pub async fn editions(&self) -> Result<Vec<Value>> {
        let data = self.get(&format!("{QURAN}/translations/list"), &[]).await?;
        data["translations"].as_array().ok_or(Error::Upstream)?.iter().map(|entry|{
            let key=token(string(entry,"key")?)?;
            let language=token(string(entry,"language_iso_code")?)?;
            Ok(json!({"id":format!("quranenc/{key}"),"provider":"quranenc","language":language,
                "direction":string(entry,"direction")?,"version":string(entry,"version")?,"source":QURAN_SOURCE,
                "version_source":"translations/list","credits":string(entry,"title")?,
                "url":format!("https://quranenc.com/en/browse/{key}"),"description":entry["description"],
                "csv_url":entry["csv_url"],"download_bytes":entry["csv_size"],
                "last_update":entry["last_update"]}))
        }).collect()
    }

    pub(crate) async fn verses(&self, key: &str, s: u32, a: Option<u32>) -> Result<Vec<Value>> {
        let url = match a {
            Some(n) => format!("{QURAN}/translation/aya/{key}/{s}/{n}"),
            None => format!("{QURAN}/translation/sura/{key}/{s}"),
        };
        let mut data = self.get(&url, &[]).await?;
        let rows = if a.is_some() {
            vec![data["result"].take()]
        } else {
            data["result"].as_array().ok_or(Error::Upstream)?.clone()
        };
        let mut verses = Vec::new();
        for (i, v) in rows.iter().enumerate() {
            let ayah = number(&v["aya"])?;
            if number(&v["sura"])? != s || ayah != a.unwrap_or(i as u32 + 1) {
                return Err(Error::Upstream);
            }
            verses.push(json!({"text":string(v,"translation")?,"notes":v["footnotes"].as_str().unwrap_or_default(),
                "provider_arabic":v["arabic_text"]}));
        }
        Ok(verses)
    }

    pub async fn languages(&self) -> Result<Vec<Value>> {
        let data = self.get(&format!("{HADITH}/languages"), &[]).await?;
        data.as_array().ok_or(Error::Upstream)?.iter().map(|entry|{
            let lang=token(string(entry,"code")?)?;
            Ok(json!({"id":format!("hadeethenc/{lang}"),"provider":"hadeethenc","language":lang,
                "credits":"HadeethEnc","url":format!("https://hadeethenc.com/{lang}"),"name":entry["native"]}))
        }).collect()
    }

    // Read the versioned export redirect without downloading a corpus on lookup.
    pub(crate) async fn hadith_export(&self, lang: &str) -> Result<Value> {
        token(lang)?;
        let _permit = self.slots.try_acquire().map_err(|_| Error::Throttled)?;
        let url = format!("https://hadeethenc.com/en/browse/download/{lang}/csv");
        let response = self.request(&url, &[], false).await?;
        let csv = response
            .headers()
            .get("location")
            .and_then(|h| h.to_str().ok())
            .ok_or(Error::Unavailable)?;
        if !csv.starts_with("https://hadeethenc.com/downloads/csv/") {
            return Err(Error::Upstream);
        }
        let version = csv
            .split_once(&format!("_{lang}-v"))
            .and_then(|(_, v)| v.strip_suffix(".csv"))
            .ok_or(Error::Unavailable)?;
        Ok(
            json!({"id":format!("hadeethenc/{lang}"),"language":lang,"provider":"hadeethenc",
            "credits":"HadeethEnc","url":format!("https://hadeethenc.com/{lang}"),
            "version":version,"version_source":url,"csv_url":csv}),
        )
    }

    pub(crate) async fn hadith(&self, lang: &str, id: u32) -> Result<Value> {
        let meta = self.hadith_export(lang).await?;
        let mut item = self
            .get(
                &format!("{HADITH}/hadeeths/one/"),
                &[("language", lang), ("id", &id.to_string())],
            )
            .await?;
        if number(&item["id"]).ok() != Some(id)
            || item["translations"]
                .as_array()
                .is_some_and(|t| !t.iter().any(|l| l == lang))
        {
            return Err(Error::Unavailable);
        }
        item["translation"] = string(&item, "hadeeth")?.into();
        item["arabic"] = item["hadeeth_ar"].clone();
        item["benefits"] = item["hints"].clone();
        hadith_record(item, &meta, id, "live")
    }

    pub async fn categories(&self, lang: &str) -> Result<Value> {
        let data = self
            .get(
                &format!("{HADITH}/categories/list/"),
                &[("language", token(lang)?)],
            )
            .await?;
        if !data.is_array() {
            return Err(Error::Unavailable);
        }
        Ok(data)
    }

    pub async fn browse(&self, lang: &str, category: u32, page: Page) -> Result<Value> {
        page.check()?;
        if category == 0 {
            return Err(Error::Invalid("Expected a category ID"));
        }
        let mut data = self
            .get(
                &format!("{HADITH}/hadeeths/list/"),
                &[
                    ("language", token(lang)?),
                    ("category_id", &category.to_string()),
                    ("page", &page.page.to_string()),
                    ("per_page", &page.per_page.to_string()),
                ],
            )
            .await?;
        let rows = data["data"].as_array_mut().ok_or(Error::Unavailable)?;
        for item in rows {
            let id = number(&item["id"])?;
            cite_hadith(item, lang, id)?;
        }
        Ok(json!({"provider":"hadeethenc","language":lang,"category_id":category,"results":data}))
    }

    pub async fn phrase(&self, lang: &str, phrase: &str, page: Page) -> Result<Value> {
        page.check()?;
        if phrase.trim().is_empty() || phrase.len() > 512 {
            return Err(Error::Invalid("Expected a phrase up to 512 bytes"));
        }
        let data = self
            .get(
                &format!("{HADITH}/hadeeths/search/"),
                &[("phrase", phrase), ("language", token(lang)?)],
            )
            .await?;
        let mut results = page.slice(data.as_array().ok_or(Error::Unavailable)?);
        for item in results["data"].as_array_mut().unwrap() {
            let id = number(&item["id"])?;
            cite_hadith(item, lang, id)?;
        }
        results["ranking"] = "hadeethenc".into();
        results["language"] = lang.into();
        Ok(results)
    }

    async fn house(&self, path: &str) -> Result<Value> {
        let key = token(self.key.as_deref().unwrap_or(PUBLIC_HOUSE_KEY))?;
        let mut value = self
            .get(&format!("{HOUSE}/{key}/main/{path}/json"), &[])
            .await?;
        redact_api_links(&mut value);
        Ok(value)
    }

    pub async fn types(&self, locale: &str, lang: &str) -> Result<Vec<Value>> {
        let data = self
            .house(&format!("sitecontent/{}/{}", token(locale)?, token(lang)?))
            .await?;
        data.as_array().ok_or(Error::Upstream)?.iter().map(|v|{
            let kind=token(string(v,"block_name")?)?;
            Ok(json!({"id":format!("islamhouse/{kind}/{lang}"),"provider":"islamhouse","language":lang,"locale":locale,
                "type":kind,"items_count":v["items_count"],"credits":"IslamHouse","url":"https://islamhouse.com"}))
        }).collect()
    }

    pub async fn items(&self, f: &Filter) -> Result<Value> {
        f.check()?;
        let prefix = match (f.author, f.topic) {
            (Some(id), _) => format!("get-author-items/{id}/"),
            (_, Some(id)) => format!("get-category-items/{id}/"),
            _ => String::new(),
        };
        let mut result = self
            .house(&format!(
                "{prefix}{}/{}/{}/{}/{}",
                f.kind, f.locale, f.language, f.page, f.per_page
            ))
            .await?;
        if !result["links"].is_object() {
            return Err(Error::Upstream);
        }
        for item in result["data"].as_array_mut().ok_or(Error::Upstream)? {
            cite_item(item, &f.locale)?;
        }
        result["locale"] = f.locale.clone().into();
        result["provider"] = "islamhouse".into();
        Ok(result)
    }

    pub async fn item(&self, locale: &str, id: u32) -> Result<Value> {
        let mut result = self
            .house(&format!("get-item/{id}/{}", token(locale)?))
            .await?;
        if number(&result["id"]).ok() != Some(id) {
            return Err(Error::Unavailable);
        }
        cite_item(&mut result, locale)?;
        Ok(result)
    }
}

pub(crate) fn hadith_record(mut item: Value, meta: &Value, id: u32, mode: &str) -> Result<Value> {
    cite_hadith(&mut item, string(meta, "language")?, id)?;
    if mode == "local" {
        // The CSV importer splits on LF and retains every other character.
        let lines = item["benefits"].as_array().ok_or(Error::Corrupt)?;
        let lines = lines.iter().map(Value::as_str).collect::<Option<Vec<_>>>();
        item["benefits_text"] = lines.ok_or(Error::Corrupt)?.join("\n").into();
    }
    item["reference"] = format!("hadeethenc/{id}").into();
    item["mode"] = mode.into();
    for field in [
        "provider",
        "language",
        "version",
        "version_source",
        "credits",
        "notice",
    ] {
        item[field] = meta[field].clone();
    }
    Ok(item)
}

fn cite_hadith(item: &mut Value, lang: &str, id: u32) -> Result<()> {
    let fields = item.as_object_mut().ok_or(Error::Upstream)?;
    fields.insert("source".into(), HADITH_SOURCE.into());
    fields.insert(
        "url".into(),
        format!("https://hadeethenc.com/{lang}/browse/hadith/{id}").into(),
    );
    Ok(())
}

pub(crate) fn cite_item(item: &mut Value, locale: &str) -> Result<()> {
    let id = number(&item["id"])?;
    let kind = match token(string(item, "type")?)? {
        "cards" => "poster",
        kind => kind,
    };
    let language = [
        "translation_language",
        "translated_language",
        "source_language",
    ]
    .iter()
    .find_map(|field| item[field].as_str().and_then(|code| token(code).ok()))
    .unwrap_or(locale);
    item["material_url"] = format!("https://islamhouse.com/{language}/{kind}/{id}/").into();
    item["locale"] = locale.into();
    item["provider"] = "islamhouse".into();
    Ok(())
}

fn redact_api_links(value: &mut Value) {
    match value {
        Value::Array(a) => a.iter_mut().for_each(redact_api_links),
        Value::Object(o) => o.retain(|name, v| {
            if matches!(name.as_str(), "api_url" | "apiurl") {
                return false;
            }
            if matches!(name.as_str(), "next" | "prev" | "first" | "last")
                && v.as_str().is_some_and(|url| url.starts_with(HOUSE))
            {
                *v = Value::Null;
            }
            redact_api_links(v);
            true
        }),
        _ => (),
    }
}
pub(crate) fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Upstream)
}
async fn body(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if !response.status().is_success()
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(Error::Upstream);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Upstream)? {
        if bytes.len() + chunk.len() > limit {
            return Err(Error::Upstream);
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}
