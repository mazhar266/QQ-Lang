# IslamHouse, QuranEnc and HadeethEnc integration plan

Design dated 13 December 2026. See the [CLI and release guide](../README.md#publisher-editions-and-offline-packs) for the implemented commands and supported search modes. Existing local sources, including Bible, Torah and Psalms, remain part of the runtime release.

**Start with one Quran translation that works both online and offline.** Let a reader open `Q:2:255` in a chosen edition immediately, save that edition for offline use, then disconnect and open the same reference. Use the same edition identifier and response fields in both cases. This tests the main architectural decision before importing thousands of works.

## What users can do without installing data

| Reader's goal | Where the data lives | What crosses the network |
| --- | --- | --- |
| Parse a reference | No corpus required | Nothing with the local parser |
| Read a verse, find a hadith or browse books online | At the publisher | Only the requested records, metadata or search results. No persistent content cache required |
| Use QQL search without a device download | On a QQ-Lang-API server with the selected texts and indexes | Query and matching records |
| Read or search offline | In selected local packs, or a full release | Initial installation and explicit updates only |

Live mode still transfers the response. It can run with **no permanent copy on either the device or our server** for supported publisher operations. Hosted search removes the device storage requirement but we must maintain the server corpus. Offline use requires local data. Keep existing local queries offline by default. Give users a separate choice to send lookups or search phrases to a provider.

## What to integrate

The [official hub](https://github.com/IslamHouse-API/multilingual-quran-hadith-islamic-content-database-api-hub) describes three services. Its 147 languages form a directory. Discover availability per edition, item and operation. The following observations came from public, read-only requests, without testing account-specific entitlements or quotas.

| Priority | Service and verified examples | First integration | Offline unit |
| --- | --- | --- | --- |
| 1 | [QuranEnc catalog](https://quranenc.com/api/v1/translations/list) returned 78 editions across 58 language codes. Three were English. | Choose by edition key, read an [ayah](https://quranenc.com/api/v1/translation/aya/english_saheeh/2/255) or [surah](https://quranenc.com/api/v1/translation/sura/english_saheeh/1), show footnotes and compare editions side by side. | One complete translation with notes and credits. Offer translated audio separately where available. |
| 2 | [HadeethEnc languages](https://hadeethenc.com/api/v1/languages) returned 72 entries. [Record 2962](https://hadeethenc.com/api/v1/hadeeths/one/?language=en&id=2962), [category browsing](https://hadeethenc.com/api/v1/hadeeths/list/?language=en&category_id=1&page=1&per_page=5) and [phrase search](https://hadeethenc.com/api/v1/hadeeths/search/?phrase=intentions&language=en) worked. | Retrieve by provider ID, show Arabic, translation, grading, attribution, explanation and benefits as distinct fields. Label publisher search separately. | One language from the [official exports](https://hadeethenc.com/en/home#downloads). Add category metadata separately if absent from the export. |
| 3 | [IslamHouse v3](https://documenter.getpostman.com/view/7929737/TzkyMfPc) reported 8,570 items for the English interface across source languages, including 2,877 books. The English-only books page reported 810. Item 2846157 included a PDF link. | Browse by type, topic, author and language. Open books, articles, fatwas, lectures and videos by ID. Start with descriptions, credits and attachment links. | Metadata by language and type, then individual attachments or explicitly selected collections. |

Counts describe the responses checked, not guaranteed coverage. The IslamHouse interface locale can change what is visible. Inventory other locales and deduplicate by provider IDs before estimating the entire library. A PDF link supports reading. Searching inside books requires a separate extraction and quality review process.

### Evidence for the first release

- The [QuranEnc API](https://quranenc.com/en/home/api) exposes a catalog with versions, dates and download URLs. The listed CSV sizes totaled about **133 MiB** across the 78 editions. That estimate covers source CSV files only. Measure installed packs, indexes and media independently.
- The [English Saheeh CSV](https://quranenc.com/downloads/csv/english_saheeh_v1.1.2-csv.1.csv) was 1,146,154 bytes. Its 6,236 distinct verse coordinates covered 114 surahs. For 2:255, both translation and footnotes matched the live API exactly. This is a one-verse comparison. Test more editions, blank notes and multiline notes before release.
- Both that export and the [HadeethEnc English CSV](https://hadeethenc.com/en/browse/download/en/csv) begin with a quoted, multiline metadata record before the column names. Preserve it. The latter identified version 1.25.0. The individual live records checked lacked a version field. Resolve the current version from provider metadata and record how it was obtained. Never guarantee a pinned historical version from a live endpoint.

## Keep language, data and transport separate

| Owner | Responsibility |
| --- | --- |
| `QQ-Lang` / `qql` | Keep grammar, parsing, reference validation, numbering, local resolution and search here. Expose a pure function to expand and validate Quran coordinates using the existing surah counts without opening a chapter. Keep HTTP clients out of the core and bindings. |
| Proposed `qql-data` tooling | Maintain the catalog schema, publisher adapters, importers, release builder and installer outside the core crate. Share adapters between the installer and API. Publish immutable data and indexes in object storage independently of binary releases. |
| `QQ-Lang-API` | Expose catalog filters and read routes, select local or live access, enforce request limits and map upstream errors. Operators manage server downloads out of band. A public lookup must never trigger an entire server install. |
| CLI, mobile and web clients | Present available editions, installation size, offline readiness, attribution, updates and removal. A hosted client can stay download-free. |

Build on [QQ-Lang's existing CDN proposal](cdn-data-plan.md). Use one inventory and installer for existing texts and new editions. Keep the current bundle and `QQL_DATA` working through migration. First publish a thin binary alongside the bundle. Move the tracked runtime corpus out of the engine checkout only after a clean build, fixture-based tests and a reproducible full install work without committed data. Keep the sibling Rust path dependency during this transition.

### Identity and representation

- **Reference** identifies a passage. **Edition** identifies a rendering. **Version** identifies a particular release. Keep `Q:2:255` stable across translations. Use `quranenc/english_saheeh` and `quranenc/bengali_rwwad` as choices. A language filter can return several editions.
- Preserve the current `Q` record's Tanzil Arabic, Emlaei and English fields. Return additional editions as separate entries with language, direction, text, notes, provider, original URL, translator or publisher, version and retrieval mode. Attribute provider Arabic separately when returned. Never put a Bengali translation in `en`.
- Use `hadeethenc/<id>` independently of `B`, `M` and their numbering schemes. Connect them only with verified, cited mappings that can express multiple matches. Keep IslamHouse item ID, source language, interface locale and attachment identity distinct.
- Keep [the existing source registry](../src/registry.rs) small. Thousands of editions, books and files belong in a paginated catalog. A local custom source can shadow a built-in code. Never forward a custom reference to a publisher by guessing from its code.

## Proposed user workflow

These are proposed CLI operations. Start with explicit installs. Add automatic, persistent chapter caching later as a separate opt-in mode.

```sh
qql data list --provider quranenc --language en
qql data install quranenc/english_saheeh
qql data install hadeethenc/en
qql data install islamhouse/books/en --metadata-only
qql data install --all --dry-run
qql data install --all
qql data update
qql data remove quranenc/english_saheeh
```

Define **all** as every published text, catalog, required map and compatible search index in one release. Preserve the earlier `--preload all` meaning for QQL runtime assets. Provide `--all --include-attachments --include-media` for a complete mirror of downloadable files. Preview unique file counts, transfer and installed sizes, free space and any unavailable or unknown-size assets before starting. Report links that remain online-only. Never label an incomplete mirror fully offline.

1. **Build once.** Prefer official bulk exports over per-record requests. Keep the upstream metadata, parse UTF-8 losslessly, validate IDs and coverage, and build per-edition chapter files. Preserve display text exactly. Store any normalization solely in derived indexes.
2. **Publish a versioned catalog.** For each pack record a stable ID, language, credits, upstream version and URL, release ID, reader compatibility, capabilities, dependencies and asset sizes and SHA-256 digests. Bind indexes to the exact text digest, analyzer and index format. Distribute the catalog from a trusted release channel.
3. **Install safely.** Resolve dependencies and deduplicate shared files. Stage, verify and atomically activate a complete version. Support resume and concurrent installs. Keep user-selected packs separate from evictable caches. Remove shared assets only after their last dependent is removed.
4. **Update consistently.** Check upstream versions and changes, revalidate changed packs, rebuild affected indexes and publish a new snapshot. Refresh server copies promptly and offer offline clients updates on reconnect. Keep the last working snapshot on failure and surface its version and update status. Replace the server context and catalog together on activation, initially by restart, because [QQL caches files for the context lifetime](../src/repo.rs).

## Proposed HTTP contract

Leave `/query`, `/parse`, `/sources` and `/health` compatible. Keep `/sources` as the code-to-name map. It currently lists registered handlers even when files are absent. Add a separate catalog for actual availability.

| Proposed route | Behavior |
| --- | --- |
| `GET /catalog?provider=quranenc&language=en` | Return paginated editions with versions, sizes and separate capabilities for live lookup, provider search, server installation, device download and QQL search. The client tracks device installs. |
| `POST /read` | Resolve a Quran reference against explicit editions. Start with one ayah, then a surah or bounded range. Return ordered passages with a `translations` array and provenance per edition. |
| `GET /hadeethenc/hadiths/2962?language=en` | Fetch a provider record. Add category and phrase search routes separately. |
| `GET /islamhouse/items?type=books&locale=en&language=en&page=1` | List a page. Use `GET /islamhouse/items/2846157?locale=en` for details and links. |

Example request for the proposed `POST /read` route

```json
{
  "q": "Q:2:255",
  "editions": ["quranenc/english_saheeh"],
  "mode": "live"
}
```

### Upstream requests

| Adapter | Base URL | Read operations |
| --- | --- | --- |
| QuranEnc | `https://quranenc.com/api/v1` | `/translations/list`, `/translation/aya/{key}/{surah}/{ayah}`, `/translation/sura/{key}/{surah}` |
| HadeethEnc | `https://hadeethenc.com/api/v1` | `/languages`, `/hadeeths/one/?language=en&id=2962`, `/hadeeths/list/?language=en&category_id=1&page=1&per_page=5`, `/hadeeths/search/?phrase=intentions&language=en` |
| IslamHouse | `https://api3.islamhouse.com/v3/{key}/main` | `/sitecontent/en/showall/json`, `/books/en/en/1/5/json`, `/get-item/2846157/en/json` |

Map the first IslamHouse language to the interface and the second to the source language on these listing routes. Read pagination from the returned `links` object. Use provider catalog download URLs for bulk imports so a filename change does not require a client update.

### Execution rules

- **Live** uses the requested publisher directly through the adapter. Fetch edition metadata and call the ayah endpoint once, or the surah endpoint once for a range. Keep content in request memory only, use `Cache-Control: no-store` and exclude payloads from logs. A provider outage should remain visible.
- **Local** reads installed data on the executing machine only. Return an actionable missing-pack error if absent. **Auto** may use live access for a missing edition only when the caller opts in. Never substitute another translation or mix releases within an edition. Reject unsupported modes or searches before network access.
- Use [QQL's parser](../src/lib.rs) and pure coordinate validation. Keep upstream I/O asynchronous outside the [shared context lock](https://github.com/mazhar266/QQ-Lang-API/blob/main/src/api.rs). Keep synchronous QQL execution in `spawn_blocking` and set numbering per request. In [startup](https://github.com/mazhar266/QQ-Lang-API/blob/main/src/main.rs), allow an explicit live-only profile with no data directory. Retain the current directory check for local deployments.
- Configure fixed upstream hosts and any issued key server-side. Redact keyed paths. Cap requests, result sizes and concurrent calls. Respect the [v3 pagination limit](https://documenter.getpostman.com/view/7929737/TzkyMfPc) of 50. Use timeouts, limited retries for transient GET failures and backoff on throttling. Distinguish invalid references, missing packs, unsupported operations, throttling and upstream failures. Confirm account limits and any bulk feed before a large sync.

### Search boundary

The [provider guide](https://github.com/IslamHouse-API/multilingual-quran-hadith-islamic-content-database-api-hub/discussions/4) describes HadeethEnc phrase search. Expose its results with the provider's ranking. Never implement a whole-corpus query by fetching every upstream page during the request.

For QQL search, first add exact matching over the selected edition locally or on the server. [Today's record search](../src/record.rs) uses Arabic, Emlaei and English. Adding translations to response metadata alone will not make them searchable. Add explicit edition selection to the searchable fields, then language-appropriate full-text indexes tested with native queries. Enable vector search only where a matching index has been evaluated. Do not reuse the default English index for another edition.

## Delivery order and release checks

| Step | Deliverable | Ready when |
| --- | --- | --- |
| 1 | Live QuranEnc catalog and single-ayah read | A server without `sources/` can parse and read 2:255 with notes, credits and version metadata. Invalid references make zero upstream requests. Existing local calls still work during a provider timeout. |
| 2 | Selective installer and full-release inventory | English and Bengali can be installed independently. Disconnect and compare each installed version against matching fixtures. Verify interrupted installs, corrupted files, no-op reinstalls, update rollback and removal. A full test release works offline. |
| 3 | HadeethEnc lookup, provider search and language packs | Categories and translations retain IDs. Missing languages are explicit. Grading and explanation stay separate. No result is silently relabeled as a Bukhari or Muslim citation. |
| 4 | IslamHouse discovery, links and optional files | Paginate, deduplicate across locales, refresh changed items, and verify offline attachment availability. A metadata-only sync downloads zero attachments. |
| 5 | Hosted and offline edition search | Compare exact and ranked results for each supported edition. Confirm index compatibility and ensure unsupported languages return a clear capability error. |

Use recorded fixtures and a local mock provider for CI. In [endpoint tests](https://github.com/mazhar266/QQ-Lang-API/blob/main/src/api/tests.rs), call the router with Tower `oneshot`, verify HTTP status and JSON, and keep comparing existing queries with `qql::Context::execute_value`. Make live provider smoke tests opt-in. Document shipped public changes in the README.

## Publication requirements

Follow the [hub's content policy](https://github.com/IslamHouse-API/multilingual-quran-hadith-islamic-content-database-api-hub#-republishing-conditions) and [HadeethEnc terms](https://documenter.getpostman.com/view/5211979/TVev3j7q). Keep original text, credits, version information and notices in exports and displays. Update copies when the publisher issues corrections. Route reported errors to the publisher. Keep HadeethEnc translations freely accessible, avoid inappropriate advertising and distinguish independent commentary from publisher text. The hub's MIT code license does not license the corpus. Verify any additional terms on account-only materials before distributing them.
