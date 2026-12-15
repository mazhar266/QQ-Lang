// SPDX-License-Identifier: GPL-3.0-or-later

use qql_data::{
    build,
    store::{Asset, Inventory, Pack, Snapshot, Store},
    Client, Error, Library, Mode, Read,
};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc};
use tempfile::tempdir;

fn release() -> Inventory {
    Inventory {
        release: "1".into(),
        reader: 1,
        ..Default::default()
    }
}
fn mock_pack(id: &str, path: &str, data: &[u8]) -> Pack {
    Pack {
        meta: json!({"id":id,"version":"1"}),
        assets: vec![Asset::new(path.into(), data)],
        ..Default::default()
    }
}

#[tokio::test]
async fn interrupted_update_preserves_the_pinned_release_and_resumes_verified_files() {
    let dir = tempdir().unwrap();
    let src = tempdir().unwrap();
    let base = src.path().to_str().unwrap();
    let client = Client::new(None);
    let mut inv = release();
    let root = dir.path();
    fs::create_dir(src.path().join("test")).unwrap();
    let first = src.path().join("test/a");
    let last = src.path().join("test/b");
    inv.packs
        .insert("a".into(), mock_pack("a", "test/a", b"old"));
    fs::write(&first, b"old").unwrap();
    Store::lock(root)
        .unwrap()
        .activate(inv.clone(), base, &client)
        .await
        .unwrap();
    let pinned = Snapshot::open(root).unwrap();
    inv.release = "2".into();
    inv.packs
        .insert("a".into(), mock_pack("a", "test/a", b"new"));
    inv.packs
        .insert("b".into(), mock_pack("b", "test/b", b"second"));
    fs::write(&first, b"new").unwrap();
    fs::write(&last, b"broken").unwrap();
    assert!(Store::lock(root)
        .unwrap()
        .activate(inv.clone(), base, &client)
        .await
        .is_err());
    assert_eq!(Snapshot::open(root).unwrap().inventory.release, "1");
    fs::remove_file(first).unwrap();
    fs::write(&last, b"second").unwrap();
    let store = Store::lock(root).unwrap();
    assert_eq!(store.preview(&inv).unwrap()["transfer_bytes"], 6);
    store.activate(inv.clone(), base, &client).await.unwrap();
    assert_eq!(fs::read(pinned.dir.join("test/a")).unwrap(), b"old");
    let store = Store::lock(root).unwrap();
    assert_eq!(store.preview(&inv).unwrap()["transfer_bytes"], 0);
    store.activate(inv, "", &client).await.unwrap();
    assert_eq!(Snapshot::open(root).unwrap().inventory.release, "2");
}

#[test]
fn runtime_keeps_all_sources_and_only_shares_the_bible_indexes() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sources");
    let dir = tempdir().unwrap();
    let mut inv = release();
    build::runtime(&src, dir.path(), &mut inv).unwrap();
    inv.validate().unwrap();
    for code in qql::Registry::with_defaults().codes() {
        assert!(inv.packs.contains_key(&format!("qql/{code}")));
    }
    let ids = inv.preload("ot?, nt?, to-full, ps, b, q").unwrap();
    assert!(ids.contains("qql/BI-fulltext"));
    assert!(ids.contains("qql/TO-vector"));
    let selection = inv.resolve(&ids).unwrap();
    let files = selection.files();
    for file in [
        "psalms/1.json",
        "torah/books.json",
        "canonical/B.json",
        "numbering/B.json",
        "quran/chapters/1.json",
        "fulltext/BI/meta.json",
    ] {
        assert!(files.contains_key(file), "{file}");
    }
    assert!(!files.contains_key("bible/GEN/1.json"));
    let bible = inv.resolve(&inv.preload("BI").unwrap()).unwrap();
    assert!(bible.files().contains_key("bible/GEN/1.json"));
    assert!(bible.files().contains_key("bible/JHN/3.json"));
    assert!(inv.preload("ot?,,b").is_err());
    let mut ctx = qql::Context::new(dir.path());
    for q in [
        "BI:OT:GEN:1:1",
        "PS:1:1",
        "NT:JHN:3:16",
        "TO:GEN:32:1",
        "B::6403",
    ] {
        assert_eq!(
            ctx.execute_value(q),
            qql::Context::new(&src).execute_value(q)
        );
    }
}

fn edition(dir: &Path, key: &str, lang: &str, word: &str) -> Pack {
    let meta = json!({"id":format!("quranenc/{key}"),"provider":"quranenc","language":lang,"version":"1.0","credits":"Test","direction":"ltr",
        "audio_path":"https://d.quranenc.com/test/"});
    let mut csv=format!("\"Translation Info:\r\n# Translation ID: {key}\r\n# Last update: (v1.0-csv.1)\",,,,\nid,sura,aya,translation,footnotes\n");
    for (i, (s, a)) in qql::Quran::all_coordinates().enumerate() {
        let text = if (s, a) == (2, 255) { word } else { "other" };
        let notes = if (s, a) == (2, 255) {
            "\"line 1\r\nline 2\""
        } else {
            ""
        };
        csv.push_str(&format!("{},{s},{a},{text},{notes}\n", i + 1));
    }
    assert!(build::quran(
        dir,
        meta.clone(),
        csv.replace("1,1,1,other", "1,1,2,other").as_bytes()
    )
    .is_err());
    let pack = build::quran(dir, meta, csv.as_bytes()).unwrap();
    assert!(pack.optional.is_empty());
    assert!(pack.meta.get("audio_path").is_none());
    pack
}

#[tokio::test]
async fn editions_keep_notes_and_scope_exact_and_ranked_matches_to_the_selected_language() {
    let dir = tempdir().unwrap();
    let mut inv = release();
    for (key, lang, text) in [
        ("english_saheeh", "en", "mercy"),
        ("bengali_rwwad", "bn", "আল্লাহ"),
        ("third", "xx", "third"),
    ] {
        inv.packs.insert(
            format!("quranenc/{key}"),
            edition(dir.path(), key, lang, text),
        );
    }
    let libdir = tempdir().unwrap();
    let client = Client::new(None);
    let roots = inv.packs.keys().cloned().collect();
    Store::lock(libdir.path())
        .unwrap()
        .activate(
            inv.resolve(&roots).unwrap(),
            dir.path().to_str().unwrap(),
            &client,
        )
        .await
        .unwrap();
    let lib = Library {
        snapshot: Arc::new(Snapshot::open(libdir.path()).unwrap()),
        client,
        builtin_quran: true,
    };
    let read = |q: &str, key: &str| {
        lib.read(Read {
            q: q.into(),
            editions: vec![format!("quranenc/{key}")],
            mode: Mode::Local,
        })
    };
    for (key, word) in [("english_saheeh", "mercy"), ("bengali_rwwad", "আল্লাহ")] {
        for q in [
            "Q:2:255".to_string(),
            format!("Q:2:\"{word}\""),
            format!("Q:?\"{word}\"~1"),
        ] {
            let result = read(&q, key).await.unwrap();
            let passage = &result["passages"][0];
            assert_eq!(passage["reference"], "Q:2:255");
            assert_eq!(passage["translations"][0]["text"], word);
            assert_eq!(passage["translations"][0]["notes"], "line 1\r\nline 2");
            assert_eq!(passage["translations"][0]["source"], "Source: QuranEnc.com");
            assert_eq!(passage["translations"][0]["translation_name"], "Test");
            assert_eq!(passage["translations"][0]["version"], "1.0");
        }
    }
    assert_eq!(
        read("Q:1:1", "english_saheeh").await.unwrap()["passages"][0]["translations"][0]["notes"],
        ""
    );
    assert_eq!(
        read("Q:\"mercy\"", "bengali_rwwad").await.unwrap()["total"],
        0
    );
    assert!(matches!(
        read("Q:?\"third\"", "third").await,
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        read("Q:1:1", "absent").await,
        Err(Error::Missing(_))
    ));
    inv.packs.get_mut("quranenc/english_saheeh").unwrap().meta["index"]["text_sha256"] =
        Value::Null;
    assert!(inv.validate().is_err());
}

#[test]
fn rejects_traversal_and_conflicting_assets() {
    let mut inv = release();
    inv.packs
        .insert("a".into(), mock_pack("a", "../outside", b"a"));
    assert!(inv.validate().is_err());
    inv.packs
        .insert("a".into(), mock_pack("a", "dir/file", b"a"));
    inv.packs
        .insert("b".into(), mock_pack("b", "dir/file", b"b"));
    assert!(inv.validate().is_err());
}

#[tokio::test]
async fn publisher_packs_are_rejected_in_downloadable_release_catalogs() {
    let dir = tempdir().unwrap();
    let mut inv = release();
    let id = "islamhouse/books/en";
    inv.packs.insert(
        id.into(),
        mock_pack(id, "islamhouse/books/en/items.json", b"fixture"),
    );
    inv.validate().unwrap();
    fs::write(
        dir.path().join("catalog.json"),
        serde_json::to_vec(&inv).unwrap(),
    )
    .unwrap();
    let err = qql_data::store::catalog(dir.path().to_str().unwrap(), &Client::new(None))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Install publisher packs directly"));
}

#[test]
fn concurrent_installs_keep_both_selections_and_remove_only_unshared_files() {
    let root = tempdir().unwrap();
    let release_dir = tempdir().unwrap();
    let dir = release_dir.path();
    fs::create_dir(dir.join("test")).unwrap();
    fs::write(dir.join("test/shared"), b"shared").unwrap();
    let mut inv = release();
    for id in ["one", "two"] {
        inv.packs
            .insert(id.into(), mock_pack(id, "test/shared", b"shared"));
    }
    fs::write(dir.join("catalog.json"), serde_json::to_vec(&inv).unwrap()).unwrap();
    let command = || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_qql-data"));
        cmd.env("QQL_PACKS", root.path()).env("QQL_RELEASE", dir);
        cmd
    };
    let mut first = command().args(["install", "one"]).spawn().unwrap();
    let mut second = command().args(["install", "two"]).spawn().unwrap();
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());
    assert_eq!(
        Snapshot::open(root.path())
            .unwrap()
            .inventory
            .selected
            .len(),
        2
    );
    assert!(command()
        .args(["remove", "one"])
        .status()
        .unwrap()
        .success());
    let active = Snapshot::open(root.path()).unwrap();
    assert_eq!(active.inventory.packs.len(), 1);
    assert!(active.dir.join("test/shared").exists());
    drop(active);
    assert!(command()
        .args(["remove", "two"])
        .status()
        .unwrap()
        .success());
    assert!(!Snapshot::open(root.path())
        .unwrap()
        .dir
        .join("test/shared")
        .exists());
}
