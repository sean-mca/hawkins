# Hawkins

A macOS desktop app for AWS FinOps, written in Rust with [Dioxus](https://dioxuslabs.com).
Inspired by [aws-finops-dashboard](https://github.com/ravikiranvm/aws-finops-dashboard).

- **Cost**: this month vs last month, by service, plus budgets.
- **Trend**: total cost for the last six months.
- **Explore**: your own Cost Explorer query. Group by any dimension or tag, filter, pick dates, daily or monthly, five cost types.
- **Audit**: rules you write. Any CloudFormation resource type, any regions, conditions on any property. Read through the Cloud Control API.
- **CSV export** on every card, and one file for all profiles.

It uses your AWS CLI profiles, SSO included. Pick one or more profiles in the sidebar.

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
