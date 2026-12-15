# Hawkins

Hawkins is a rust-only, built in Dioxus application for finops tracking, reporting, etc on AWS. You may ask the user ?s to fill
out this section more. Inspired by: https://github.com/ravikiranvm/aws-finops-dashboard. Ues dioxus for a desltop app, use glass stylin on MacOS. only build for macOS, apple silicon. we do not ever build for windows. 

When speaking to the user: ONLY simplified technical english, only short and concise sentences. no llm jargon, etc. 

## Code rules

```toml
[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
unwrap_used = "forbid"
expect_used = "forbid"
indexing_slicing = "forbid"
```

The three clippy lints are `forbid`, not `deny`, so neither `#[allow(...)]` nor `#[expect(...)]` can silence them anywhere: write the code so they never fire.

- **Adhere to rules/** ALL CODE MUST ADHERE TO RULES. there are no exceptions, whatsoever.
- **Deserialization is validation.** Any type parsed from a manifest, ledger row, checkpoint, or sandbox output uses `#[serde(try_from = ...)]` and goes through the same constructor as hand-built values. Raw input structs use `#[serde(deny_unknown_fields)]`.
- **Validated types have private fields and no setters.** If a value exists, it is valid.
- **Errors separate blame.** Library crates use `thiserror` enums that distinguish "the candidate did something wrong" (an `Outcome`, never retried) from "infrastructure failed" (retried). `BoxError` appears only at Lambda handler boundaries.
- **Order must be stable.** Use `BTreeMap` and `BTreeSet`, or sort into a `Vec`, anywhere iteration order can affect output, hashing, or which durable operations get created.
- **No C in our own crates.** No OpenSSL, no libgit2. The crypto provider under rustls is the one accepted exception.
- **No git in the trusted path.** An experiment is a base tarball hash plus a unified diff, applied inside the guest with a pure-Rust patch crate. The read-only clean check on the user's own working tree is the one exception; see Environments and source.
- **Commands are argv arrays.** Never build a shell string from manifest or model input.
- **Supply chain.** Commit `Cargo.lock`. `cargo deny check` gates every build. Pin git dependencies by `rev`.
- **AWS CLI**: Should work with --profile option in the aws cli. Users will have their own SSO in place, use it.

## Workspace

- `crates/hawkins-core`: plain types (money in micro-dollars, UTC dates, reports). No I/O.
- `crates/hawkins-aws`: AWS Rust SDK calls per profile (`Session::connect` uses the AWS CLI profile, SSO included). Errors: `Refused` (not retried), `Infra` (retryable), `BadData`.
- `crates/hawkins-app`: Dioxus 0.7 desktop app, binary `hawkins`. Look = shadcn/ui neutral theme (`tailwind.css`, shadcn values, no custom colors). Glass = transparent window + `window-vibrancy` behind the sidebar; main area is a solid shadcn inset panel.
- UI: use rust-ui components (https://rust-ui.com), never hand-rolled ones. They live in `crates/hawkins-app/src/ui/` (copied from rust-ui at a pinned commit, see `ui/mod.rs`; the `ui` CLI cannot install Dioxus components yet). Add one: copy `app_crates/registry/src/ui/<name>.rs` from the same commit, fix lints, note local changes at the top. Theme: `crates/hawkins-app/tailwind.css` (rust-ui variable names); dx builds it to `assets/tailwind.css`. Without dx: `~/.dx/tailwind/tailwindcss-v4.1.5 -i tailwind.css -o assets/tailwind.css --minify` in the crate dir, and commit the output.
- Pages (`nav::Page`, flows after Cloudscape): Overview (start page: totals, 6-month chart, top services, budgets; month/service click drills into Explore), Explore (user-built Cost Explorer query; runs only on Run/Refresh/open saved/drill since each call costs $0.01; saved queries in `queries.json` via `hawkins_core::QueryBook`), Audit (one findings table, is/is not filters, row opens a Sheet with `Finding::properties`), Audit rules (list → Create / rule page / Edit, breadcrumbs). Profiles are a MultiSelect in the top bar; every page shows all of them in one table with a Profile column.
- Page data: `feed::use_feed` per page in `App` (`Feeds` context). Loads only while its page is open and its inputs changed; old data stays while reloading. Results of actions go to the message bar (`AppState::success` / `error`, `nav::FlashBar`). Forms set `AppState::dirty`; `AppState::go` asks "Leave without saving?", `go_now` does not.
- Audit: no built-in checks. Users write rules (`hawkins_core::audit::AuditRule`): any CloudFormation resource type, regions (empty = `RegionScope::Default`, resolved from `Settings::audit_regions`: profile's region (default), all enabled, or chosen), conditions on property paths (`Tags[Key=Owner].Value`), all/any, shown properties. Hawkins reads resources through the Cloud Control API (`hawkins-aws/src/audit.rs`), rules on the same (type, region, filter, read mode) share one scan task, a failed read skips that resource (5 in a row stops the scan), failures in `AuditReport::errors`. A region where every scan gets AccessDenied goes to `AuditReport::refused_regions` (one note, not errors) unless no region worked. `example_rules()` are editable starting points only. Never add service-specific scanners. Rule Create/Edit is `builder.rs` (`RuleBuilder`): a sample (`hawkins_aws::fetch_samples`: one list call + full reads of up to `MAX_SAMPLE`, cached in memory per session in `SampleCache`, never on disk), fields learned by `hawkins_core::sample::profile_fields`, condition tokens, live match count via `explain`, a Sheet inspector to add values, `needs_full_read` hints, `rule_sentence` as the default name.
- Settings files (`store.rs`): `~/Library/Application Support/Hawkins/audit.json`, `queries.json`, and `settings.json` (`hawkins_core::Settings`, `{"version":1,"audit_regions":{"mode":"profile|all|chosen","regions":[...]}}`). Audit rules live in `~/Library/Application Support/Hawkins/audit.json` (`{"version":1,"rules":[...]}`), parsed through `AuditConfig` / `RuleDraft` (`try_from`, `deny_unknown_fields`). A bad file is reported and can be moved to `.bak`, never overwritten silently.
- CSV export: `hawkins_core::export` builds the text (formula cells get a leading `'`); the app saves to `~/Downloads`, never overwriting. Each table has Export CSV (`shared::ExportCsv`): all loaded profiles in one file (`combine_csv`), with "Show in Finder" in the message bar. Cost CSV holds service and budget rows (`row_type`).
- Charts: `crates/hawkins-app/src/chart.rs`, SVG drawn in Rust (user chose this over rust-ui's ApexCharts, which is not MIT). shadcn `--chart-*` colors only.
- Bundle: `dx bundle --macos --release -p hawkins-app --package-types macos --target aarch64-apple-darwin --out-dir target/bundle` gives `target/bundle/Hawkins.app`. Settings in `crates/hawkins-app/Dioxus.toml`.
- Release: bump `version` in `Cargo.toml`, bundle, `ditto -c -k --keepParent Hawkins.app Hawkins-VERSION-arm64.zip`, tag `vVERSION`, `gh release create` with the zip. Then update `version` and `sha256` in `Casks/hawkins.rb` in the tap repo `sean-mca/homebrew-tap` (`brew install --cask sean-mca/tap/hawkins`).
- Do not use `#[tokio::test]` or clap derive: their expansions `allow` a forbidden lint (E0453).

Gates: `cargo clippy --workspace --all-targets`, `cargo test --workspace`, `cargo doc --workspace --no-deps`, `cargo deny check`.
Live check: `HAWKINS_TEST_PROFILE=name cargo test -p hawkins-aws --test live -- --ignored --nocapture`.
