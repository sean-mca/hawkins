# Hawkins

A macOS desktop app for AWS FinOps, written in Rust with [Dioxus](https://dioxuslabs.com).
Inspired by [aws-finops-dashboard](https://github.com/ravikiranvm/aws-finops-dashboard).

- **Overview**: this month vs last month, six months of cost, top services, and budgets. Click a month or a service to explore it.
- **Explore**: your own Cost Explorer query. Group by any dimension or tag, filter (is / is not), pick dates, daily or monthly, five cost types. Save queries and pick one to open first.
- **Audit**: every resource that matches a rule you wrote, in one table. Filter by rule, profile, region, or type; click a row for all its properties.
- **Audit rules**: any CloudFormation resource type, any regions, conditions on any property. Read through the Cloud Control API. Start blank or from a template.
- **CSV export** for every table, all picked profiles in one file.

It uses your AWS CLI profiles, SSO included. Pick one or more profiles at the top of the window; every page shows them together with a Profile column.

macOS on Apple silicon only.

## Install

```sh
brew install --cask sean-mca/tap/hawkins
```

The app is not signed with an Apple Developer ID yet. If macOS blocks it on first launch,
right-click Hawkins in Applications and choose Open, or run:

```sh
xattr -dr com.apple.quarantine /Applications/Hawkins.app
```

## AWS permissions

Read-only access is enough: `ce:GetCostAndUsage`, `ce:GetDimensionValues`, `ce:GetTags`,
`budgets:ViewBudget`, `sts:GetCallerIdentity`, `ec2:DescribeRegions`, and for audit rules
`cloudcontrol:ListResources`, `cloudcontrol:GetResource`, `cloudformation:ListTypes`,
`cloudformation:DescribeType`, plus read access for the resource types your rules use.
Each Cost Explorer request costs $0.01.

## Build

```sh
cargo install dioxus-cli --version 0.7.9
dx serve -p hawkins-app --platform desktop          # run locally
dx bundle --macos --release -p hawkins-app --package-types macos \
  --target aarch64-apple-darwin --out-dir target/bundle   # target/bundle/Hawkins.app
```

Checks: `cargo clippy --workspace --all-targets`, `cargo test --workspace`,
`cargo doc --workspace --no-deps`, `cargo deny check`.

## License

MIT
