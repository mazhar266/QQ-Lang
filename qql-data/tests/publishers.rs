// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(feature = "mock")]
use axum::{http::Uri, response::IntoResponse, Json, Router};
use qql_data::{
    build,
    store::{Inventory, Snapshot, Store},
    Client, Filter, Library, Mode, Page, Read,
};
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[tokio::test]
async fn metadata_import_paginates_combines_locales_and_only_downloads_explicit_files() {
    let files = Arc::new(AtomicUsize::new(0));
    let counter = files.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        let count = counter.clone();
        async move {
            if uri.path() == "/file.pdf" {
                count.fetch_add(1, Ordering::SeqCst);
                return b"pdf fixture".to_vec().into_response();
            }
            let parts: Vec<_> = uri.path().split('/').collect();
            let item = |id, locale: &str| {
                json!({"id":id,"type":"books","title":locale,
                "source_language":"en","description":"Publisher text with test-key unchanged.",
                "attachments":[
                    {"url":"https://d1.islamhouse.com/file.pdf","extension_type":"PDF"},
                    {"url":"https://d1.islamhouse.com/file.mp3","extension_type":"MP3"}
                ]})
            };
            if parts[4] == "get-item" {
                return Json(item(2, parts[6])).into_response();
            }
            assert_eq!(parts[4], "books");
            assert_eq!(parts[6], "en");
            let page: u32 = parts[7].parse().unwrap();
            Json(json!({"links":{"current_page":page,"pages_number":2},
              "data":[item(page, parts[5])]}))
            .into_response()
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = Client::mock(socket.local_addr().unwrap().port());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let id = "islamhouse/books/en";
    let mut pack = build::import(tmp.path(), &client, id, &["en".into(), "fr".into()])
        .await
        .unwrap();
    assert_eq!(pack.meta["items_count"], 2);
    assert_eq!(pack.optional.len(), 2);
    assert_eq!(files.load(Ordering::SeqCst), 0);
    let media = pack.optional.iter().find(|f| f.media).unwrap().path.clone();
    assert!(
        build::mirror(&client, tmp.path(), &mut pack, false, false, &[media])
            .await
            .is_err()
    );
    build::mirror(&client, tmp.path(), &mut pack, true, false, &[])
        .await
        .unwrap();
    assert_eq!(files.load(Ordering::SeqCst), 1);
    let mut inv = Inventory {
        reader: 1,
        release: "fixture".into(),
        ..Default::default()
    };
    inv.packs.insert(id.into(), pack);
    Store::lock(root.path())
        .unwrap()
        .activate(inv, tmp.path().to_str().unwrap(), &client)
        .await
        .unwrap();
    let lib = Library {
        snapshot: Arc::new(Snapshot::open(root.path()).unwrap()),
        client,
        builtin_quran: true,
    };
    let f = Filter {
        kind: "books".into(),
        language: "en".into(),
        ..Filter::default()
    };
    let listing = lib.items(f.clone(), None).await.unwrap();
    assert_eq!(
        listing["data"][0]["material_url"],
        "https://islamhouse.com/en/books/1/"
    );
    let live_item = lib.items(f, Some(2)).await.unwrap();
    assert_eq!(
        live_item["material_url"],
        "https://islamhouse.com/en/books/2/"
    );
    assert_eq!(
        live_item["description"],
        "Publisher text with test-key unchanged."
    );
    server.abort();
    let f = Filter {
        mode: Mode::Local,
        locale: "fr".into(),
        ..Filter::default()
    };
    let item = lib.items(f.clone(), Some(2)).await.unwrap();
    assert_eq!(item["title"], "fr");
    assert_eq!(item["material_url"], live_item["material_url"]);
    assert_eq!(item["attachments"][1]["offline"], false);
    assert!(item["attachments"][1].get("asset").is_none());
    assert_eq!(item["attachments"][0]["offline"], true);
    let path = item["attachments"][0]["asset"].as_str().unwrap();
    std::fs::write(lib.snapshot.dir.join(path), b"broken").unwrap();
    assert_eq!(
        lib.items(f, Some(2)).await.unwrap()["attachments"][0]["offline"],
        false
    );
}

#[tokio::test]
async fn hadith_export_preserves_id_notice_grade_and_category_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let data=b"\"# language: English\r\n# last update: (v1.25.0)\",,,,,,,,\nid,lang,hadith_text_ar,hadith_text,explanation,grade,takhrij,benefits\n2962,en,ar,translation,explanation,[grade],[source],\"one\ntwo\"\n";
    let meta =
        json!({"id":"hadeethenc/en","language":"en","version":"1.25.0","provider":"hadeethenc"});
    let pack = build::hadith(tmp.path(), meta, data, &json!([{"id":"85"}])).unwrap();
    let mut inv = Inventory {
        reader: 1,
        release: "fixture".into(),
        ..Default::default()
    };
    inv.packs.insert("hadeethenc/en".into(), pack);
    let client = Client::mock(1);
    Store::lock(root.path())
        .unwrap()
        .activate(inv, tmp.path().to_str().unwrap(), &client)
        .await
        .unwrap();
    let lib = Library {
        snapshot: Arc::new(Snapshot::open(root.path()).unwrap()),
        client,
        builtin_quran: true,
    };
    let item = lib.hadith("en", 2962, Mode::Local).await.unwrap();
    assert_eq!(item["reference"], "hadeethenc/2962");
    assert_eq!(item["source"], "Source: HadeethEnc.com");
    assert_eq!(item["grade"], "[grade]");
    assert_eq!(item["benefits"][1], "two");
    assert_eq!(item["benefits_text"], "one\ntwo");
    assert_eq!(item["attribution"], "[source]");
    assert!(item["notice"].as_str().unwrap().contains("1.25.0"));
    assert_eq!(
        lib.categories("en", Mode::Local, Page::default())
            .await
            .unwrap()["data"][0]["id"],
        "85"
    );
    assert!(lib.hadith("bn", 2962, Mode::Local).await.is_err());
}

#[tokio::test]
#[ignore = "opt-in public publisher smoke test"]
async fn public_live_ayah() {
    let lib = Library {
        snapshot: Arc::new(Snapshot::default()),
        client: Client::new(None),
        builtin_quran: true,
    };
    let result = lib
        .read(Read {
            q: "Q:2:255".into(),
            editions: vec!["quranenc/english_saheeh".into()],
            mode: Mode::Live,
        })
        .await
        .unwrap();
    let translation = &result["passages"][0]["translations"][0];
    assert!(!translation["notes"].as_str().unwrap().is_empty());
    assert_eq!(translation["source"], "Source: QuranEnc.com");
    assert!(!translation["translation_name"].as_str().unwrap().is_empty());
    assert!(!translation["version"].as_str().unwrap().is_empty());
}
