// SPDX-License-Identifier: GPL-3.0-or-later

//! Edition-specific word postings. Display strings never pass through the analyzer.
use crate::{
    store::{hash, Asset},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use unicode_segmentation::UnicodeSegmentation;

pub fn text_digest(assets: &[Asset]) -> String {
    hash(
        assets
            .iter()
            .filter(|a| a.path.contains("/chapters/"))
            .map(|a| a.sha256.as_str())
            .collect::<String>()
            .as_bytes(),
    )
}

pub fn spec(language: &str, assets: &[Asset]) -> Option<Value> {
    matches!(language,"en"|"bn").then(||json!({"format":"qql-bm25-v1","analyzer":format!("unicode-words-{language}-v1"),"text_sha256":text_digest(assets)}))
}

#[derive(Default, Serialize, Deserialize)]
pub struct Index {
    pub spec: Value,
    lengths: Vec<u32>,
    postings: BTreeMap<String, Vec<(usize, u32)>>,
}
impl Index {
    pub fn add(&mut self, text: &str) {
        let mut counts = BTreeMap::new();
        let mut length = 0;
        for word in text.unicode_words() {
            *counts.entry(word.to_lowercase()).or_default() += 1;
            length += 1;
        }
        let doc = self.lengths.len();
        self.lengths.push(length);
        for (term, count) in counts {
            self.postings.entry(term).or_default().push((doc, count));
        }
    }

    pub fn scores(&self, term: &str, expected: &Value) -> Result<HashMap<usize, f64>> {
        if &self.spec != expected || self.lengths.len() != 6236 {
            return Err(Error::Corrupt);
        }
        let n = self.lengths.len() as f64;
        let mean = self.lengths.iter().map(|&v| v as f64).sum::<f64>() / n;
        let mut scores = HashMap::new();
        for word in term.unicode_words() {
            let Some(matches) = self.postings.get(&word.to_lowercase()) else {
                continue;
            };
            let idf = ((n + 1.) / (matches.len() as f64 + 0.5)).ln();
            for &(doc, count) in matches {
                let len = *self.lengths.get(doc).ok_or(Error::Corrupt)? as f64;
                let tf = count as f64;
                *scores.entry(doc).or_default() +=
                    idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * len / mean));
            }
        }
        Ok(scores)
    }
}
