// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::{ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use qql_data::{
    build,
    store::{self, Inventory, Snapshot, Store},
    Client, Filter, Library, Mode, Page, Read,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[path = "../../src/bin/qql/packs.rs"]
mod packs;

#[derive(Parser)]
struct Cli {
    #[arg(long, env = "QQL_RELEASE", global = true)]
    release: Option<String>,
    #[command(subcommand)]
    cmd: Command,
}
#[derive(Subcommand)]
enum Command {
    /// List installed packs, a configured release or a live provider catalog.
    List {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(long)]
        installed: bool,
    },
    /// Read or search explicit QuranEnc editions.
    Read {
        q: String,
        #[arg(long = "edition", required = true, value_delimiter = ',')]
        editions: Vec<String>,
        #[arg(long, default_value = "local")]
        mode: Mode,
        #[arg(long, env = "QQL_DATA", default_value = "./sources")]
        data: PathBuf,
        #[arg(long)]
        source: Vec<String>,
    },
    /// Browse IslamHouse metadata, or show an item and its attachment IDs.
    Items {
        id: Option<u32>,
        #[arg(long = "type", default_value = "showall")]
        kind: String,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long, default_value = "showall")]
        language: String,
        #[arg(long, default_value = "local")]
        mode: Mode,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(long)]
        author: Option<u32>,
        #[arg(long)]
        topic: Option<u32>,
    },
    /// Read a HadeethEnc record by publisher ID.
    Hadith {
        id: u32,
        #[arg(long, default_value = "en")]
        language: String,
        #[arg(long, default_value = "local")]
        mode: Mode,
    },
    /// Assemble a new release directory from runtime assets and publisher exports.
    Build {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        version: String,
        #[arg(long)]
        runtime: Option<PathBuf>,
        packs: Vec<String>,
        #[command(flatten)]
        options: Options,
    },
    /// Stage and verify all selected packs before activating them together.
    Install {
        #[arg(required_unless_present = "all")]
        packs: Vec<String>,
        #[arg(long, conflicts_with = "packs")]
        all: bool,
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        options: Options,
    },
    /// Install runtime sources or indexes from a release.
    Preload { selectors: String },
    /// Refresh the selected packs, preserving the previous snapshot on failure.
    Update {
        #[arg(long)]
        dry_run: bool,
    },
    /// Drop a selection and any assets that no other pack needs.
    Remove { pack: String },
    /// Verify every active file and print the active directory.
    Verify,
}
#[derive(Args, Default)]
struct Options {
    #[arg(long,conflicts_with_all=["include_attachments","include_media","file"])]
    metadata_only: bool,
    #[arg(long)]
    include_attachments: bool,
    #[arg(long)]
    include_media: bool,
    #[arg(long)]
    file: Vec<String>,
    #[arg(long, default_value = "en", value_delimiter = ',')]
    locale: Vec<String>,
}
fn print(value: &Value) {
    println!("{}", serde_json::to_string_pretty(value).unwrap());
}

async fn compile(
    root: &Path,
    inv: &mut Inventory,
    ids: &[String],
    opt: &Options,
    client: &Client,
) -> Result<()> {
    for id in ids {
        let mut pack = build::import(root, client, id, &opt.locale).await?;
        build::mirror(
            client,
            root,
            &mut pack,
            opt.include_attachments,
            opt.include_media,
            &opt.file,
        )
        .await?;
        inv.packs.insert(id.clone(), pack);
    }
    inv.validate()
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = packs::root();
    let client = Client::new(env::var("ISLAMHOUSE_KEY").ok());
    let library = || -> Result<Library> {
        Ok(Library {
            client: client.clone(),
            snapshot: Arc::new(Snapshot::open(&root)?),
            builtin_quran: true,
        })
    };
    let (ids, all, selectors, dry, options, update) = match cli.cmd {
        Command::Read {
            q,
            editions,
            mode,
            data,
            source,
        } => {
            let mut context = qql::Context::new(data);
            context.load_manifest()?;
            for manifest in source {
                context.add_sources_from(manifest)?;
            }
            let mut lib = library()?;
            lib.builtin_quran = context
                .registry_mut()
                .get("Q")
                .is_some_and(|s| s.is_builtin_quran());
            print(&lib.read(Read { q, editions, mode }).await?);
            return Ok(());
        }
        Command::Items {
            id,
            kind,
            locale,
            language,
            mode,
            page,
            author,
            topic,
        } => {
            let filter = Filter {
                kind,
                locale,
                language,
                mode,
                page,
                author,
                topic,
                ..Filter::default()
            };
            print(&library()?.items(filter, id).await?);
            return Ok(());
        }
        Command::Hadith { id, language, mode } => {
            print(&library()?.hadith(&language, id, mode).await?);
            return Ok(());
        }
        Command::List {
            provider,
            language,
            locale,
            page,
            installed,
        } => {
            let lib = library()?;
            let page = Page { page, per_page: 50 };
            page.check()?;
            if let Some(base) = cli.release.filter(|_| !installed) {
                let catalog = store::catalog(&base, &client).await?;
                let entries = catalog
                    .packs
                    .iter()
                    .filter(|(_, p)| {
                        provider.as_ref().is_none_or(|v| p.meta["provider"] == *v)
                            && language.as_ref().is_none_or(|v| p.meta["language"] == *v)
                    })
                    .map(|(id, p)| {
                        let mut entry = p.meta.clone();
                        entry["bytes"] = p.assets.iter().map(|a| a.bytes).sum::<u64>().into();
                        entry["installed_version"] = lib
                            .snapshot
                            .inventory
                            .packs
                            .get(id)
                            .map(|p| p.meta["version"].clone())
                            .into();
                        entry["update_available"] = (!entry["installed_version"].is_null()
                            && entry["installed_version"] != entry["version"])
                            .into();
                        entry
                    })
                    .collect::<Vec<_>>();
                print(&page.slice(&entries));
            } else {
                let mode = if installed || provider.is_none() {
                    Mode::Local
                } else {
                    Mode::Live
                };
                print(
                    &lib.catalog(
                        &provider.unwrap_or_default(),
                        &language.unwrap_or_default(),
                        &locale,
                        page,
                        mode,
                    )
                    .await?,
                );
            }
            return Ok(());
        }
        Command::Build {
            output,
            version,
            runtime,
            packs,
            options,
        } => {
            ensure!(!output.exists(), "Release directory already exists");
            let parent = output
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::create_dir_all(parent)?;
            let temp = tempfile::tempdir_in(parent)?;
            let mut inv = Inventory {
                reader: 1,
                release: version,
                ..Default::default()
            };
            if let Some(dir) = runtime {
                build::runtime(&dir, temp.path(), &mut inv)?;
            }
            compile(temp.path(), &mut inv, &packs, &options, &client).await?;
            ensure!(!inv.packs.is_empty(), "Select packs or --runtime");
            fs::write(
                temp.path().join("catalog.json"),
                serde_json::to_vec_pretty(&inv)?,
            )?;
            fs::rename(temp.path(), &output)?;
            print(
                &json!({"release":inv.release,"packs":inv.packs.len(),"files":inv.files().len()}),
            );
            return Ok(());
        }
        Command::Verify => {
            let lib = library()?;
            for (path, asset) in lib.snapshot.inventory.files() {
                ensure!(
                    asset.verify(&lib.snapshot.dir.join(path)),
                    "Failed verification: {path}"
                );
            }
            print(
                &json!({"verified":lib.snapshot.inventory.files().len(),"path":lib.snapshot.dir}),
            );
            return Ok(());
        }
        Command::Remove { pack } => {
            let store = Store::lock(&root)?;
            let mut roots = store.active.inventory.selected.clone();
            ensure!(
                roots.remove(&pack),
                "Not an explicitly installed pack: {pack}"
            );
            let next = store.active.inventory.resolve(&roots)?;
            ensure!(
                !next.packs.contains_key(&pack),
                "Still required by another pack"
            );
            return store.activate(next, "", &client).await;
        }
        Command::Install {
            packs,
            all,
            dry_run,
            options,
        } => (packs, all, None, dry_run, options, false),
        Command::Preload { selectors } => (
            vec![],
            false,
            Some(selectors),
            false,
            Options::default(),
            false,
        ),
        Command::Update { dry_run } => (vec![], false, None, dry_run, Options::default(), true),
    };
    let store = Store::lock(&root)?;
    let old = &store.active.inventory;
    let mut roots = old.selected.clone();
    let temp = tempfile::tempdir()?;
    let direct = cli.release.is_none();
    let (mut next, base) = if let Some(base) = cli.release {
        let mut inv = store::catalog(&base, &client).await?;
        if all {
            roots.extend(inv.packs.keys().cloned());
        }
        if let Some(selector) = selectors {
            roots.extend(inv.preload(&selector)?);
        }
        // Preserve independent publisher selections when adding a runtime release.
        // Never combine runtime files from different releases.
        let has_runtime = inv.packs.keys().any(|k| k.starts_with("qql/"));
        for (id, pack) in &old.packs {
            if !id.starts_with("qql/") || !has_runtime {
                inv.packs.entry(id.clone()).or_insert_with(|| pack.clone());
            }
        }
        roots.extend(ids);
        let mut next = inv.resolve(&roots)?;
        for (id, p) in &mut next.packs {
            let keep: BTreeSet<_> = old
                .packs
                .get(id)
                .into_iter()
                .flat_map(|p| p.assets.iter().map(|a| &a.path))
                .collect();
            let optional: std::collections::BTreeMap<_, _> =
                p.optional.iter().map(|f| (&f.path, f)).collect();
            p.assets.retain(|a| {
                optional.get(&a.path).is_none_or(|f| {
                    keep.contains(&a.path)
                        || options.file.contains(&a.path)
                        || if f.media {
                            options.include_media
                        } else {
                            options.include_attachments
                        }
                })
            });
        }
        (next, base)
    } else {
        ensure!(
            !all && selectors.is_none(),
            "Set QQL_RELEASE to a trusted release directory or HTTPS URL"
        );
        let mut inv = old.clone();
        inv.reader = 1;
        if inv.release.is_empty() {
            inv.release = "publisher".into();
        }
        let requested = if update {
            roots
                .iter()
                .filter(|id| !id.starts_with("qql/"))
                .cloned()
                .collect()
        } else {
            ids
        };
        ensure!(
            !requested.is_empty(),
            "No direct publisher selections to update"
        );
        let mut report = Vec::new();
        for id in requested {
            let previous = inv.packs.get(&id);
            let verified = previous.is_some_and(|p| {
                p.assets
                    .iter()
                    .all(|a| a.verify(&store.active.dir.join(&a.path)))
            });
            let has_locales = previous.is_some_and(|p| {
                !id.starts_with("islamhouse/")
                    || options.locale.iter().all(|l| {
                        p.meta["locales"]
                            .as_array()
                            .is_some_and(|ls| ls.iter().any(|v| v == l))
                    })
            });
            if !update
                && verified
                && has_locales
                && !options.include_media
                && !options.include_attachments
                && options.file.is_empty()
            {
                report.push(json!({"pack":id,"transfer_bytes":0,"status":"installed"}));
                continue;
            }
            let mut opt = Options {
                locale: options.locale.clone(),
                include_media: options.include_media,
                include_attachments: options.include_attachments,
                file: options.file.clone(),
                ..Options::default()
            };
            if let Some(p) = previous {
                if !options.metadata_only {
                    opt.file.extend(
                        p.assets
                            .iter()
                            .filter(|a| a.path.starts_with("files/"))
                            .map(|a| a.path.clone()),
                    );
                }
                if let Ok(locales) =
                    serde_json::from_value::<Vec<String>>(p.meta["locales"].clone())
                {
                    if update {
                        opt.locale = locales;
                    } else {
                        opt.locale.extend(locales);
                        opt.locale.sort();
                        opt.locale.dedup();
                    }
                }
            }
            if dry || update {
                let info = build::describe(&client, &id, &opt.locale).await?;
                let unchanged = verified
                    && previous.is_some_and(|p| {
                        !info["version"].is_null()
                            && p.meta["version"] == info["version"]
                            && p.meta["csv_url"] == info["csv_url"]
                            && p.meta["last_update"] == info["last_update"]
                    });
                let transfer = if unchanged {
                    json!(0)
                } else {
                    info["download_bytes"].clone()
                };
                report.push(
                    json!({"pack":id,"installed_version":previous.map(|p|&p.meta["version"]),
                    "version":info["version"],"transfer_bytes":transfer,"installed_bytes":null,
                    "update_available":info["version"].as_str().map(|_|previous.is_some() && !unchanged)}),
                );
                if dry || unchanged {
                    continue;
                }
            }
            compile(
                temp.path(),
                &mut inv,
                std::slice::from_ref(&id),
                &opt,
                &client,
            )
            .await?;
            roots.insert(id);
        }
        if dry {
            print(
                &json!({"source":"publisher","packs":report,"free_bytes":fs2::available_space(&root)?}),
            );
            return Ok(());
        }
        (
            inv.resolve(&roots)?,
            temp.path()
                .to_str()
                .context("Invalid temp path")?
                .to_owned(),
        )
    };
    for file in &options.file {
        ensure!(
            next.files().contains_key(file.as_str()),
            "Attachment unavailable: {file}"
        );
    }
    next.selected = roots;
    let preview = store.preview(&next)?;
    if dry {
        print(&preview);
        return Ok(());
    }
    if direct {
        // The staging bytes are chapter JSON and indexes. The original bulk
        // downloads have already completed and can have very different sizes.
        let mut staging = preview.clone();
        let fields = staging.as_object_mut().unwrap();
        let bytes = fields.remove("transfer_bytes").unwrap();
        fields.insert("staging_bytes".into(), bytes);
        eprintln!("{staging}");
    } else {
        eprintln!("{preview}");
    }
    ensure!(
        preview["free_bytes"].as_u64() >= preview["transfer_bytes"].as_u64(),
        "Insufficient disk space"
    );
    store.activate(next, &base, &client).await
}
