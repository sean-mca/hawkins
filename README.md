# Hawkins

Hawkins is a macOS app that shows your AWS costs and finds waste.
It is written in Rust with [Dioxus](https://dioxuslabs.com).
Inspired by [aws-finops-dashboard](https://github.com/ravikiranvm/aws-finops-dashboard).

It runs on macOS 13 or later, on Apple silicon (M1 or newer) only.

## Install

You need [Homebrew](https://brew.sh).

```sh
brew install --cask sean-mca/tap/hawkins
```

If Homebrew says the tap is not trusted, trust it, then run the install again:

```sh
brew trust sean-mca/tap
```

**First launch.** The app is not signed with an Apple Developer ID yet, so macOS may block it.
To open it, right-click Hawkins in Applications and choose **Open**. Or run:

```sh
xattr -dr com.apple.quarantine /Applications/Hawkins.app
```

**Update:**

```sh
brew update && brew upgrade --cask hawkins
```

**Remove:**

```sh
brew uninstall --cask hawkins          # keeps your rules and saved queries
brew uninstall --zap --cask hawkins    # also deletes them
```

## Before you start

Hawkins uses your AWS CLI profiles from `~/.aws/config` and `~/.aws/credentials`.
It does not store any AWS keys.

1. Set up a profile, if you have none: `aws configure sso`
2. If the profile uses SSO, log in: `aws sso login --profile NAME`
3. Open Hawkins.

If a login runs out, Hawkins shows the error and the command to log in again.

## How to use it

### Pick profiles

Use the **profile picker** at the top right of the window. You can pick more than one.
Every page shows all picked profiles in one table, with a **Profile** column.
If one profile fails, the others still show, and a warning lists the one that failed.

### Pages

The sidebar has four pages.

**Overview** (start page)
- Cost so far this month, and all of last month.
- A chart of the last 6 months.
- Top services, and your AWS Budgets.
- Click a month to see it day by day in Explore.
- Click a service to see its last 30 days by usage type in Explore.

**Explore**
- Build your own cost query:
  - **Dates:** a quick pick (such as "Last 30 days") or any start and end date.
  - **Step:** daily or monthly.
  - **Cost type:** unblended, amortized, blended, net unblended, or net amortized.
  - **Group by:** service, region, account, usage type, instance type, a tag, and more.
  - **Filters:** a field, "is" or "is not", and a value. Click "is" on a filter to change it to "is not".
- Press **Run** to load the result. Each run costs $0.01 per profile (AWS charges this).
- **Saved queries:** save a query with a name, and set one as the default to open first.
  "Unsaved changes" shows when the form no longer matches the saved query.
- Tags show up only after you turn them on as cost allocation tags in AWS Billing.

**Audit**
- One table of every resource that matches one of your rules.
- Filter by rule, profile, region, or type, with "is" or "is not".
- Click a row to see all of the resource's properties in a side panel.
- **Regions** (top of the page): where rules with no regions of their own look.
  - **Profile's region** (default): the `region` set in each AWS profile. A profile with no region uses `us-east-1`.
  - **All enabled regions**: every region turned on for the account.
  - **Chosen regions**: only the regions you pick.
- If AWS denies access to a whole region (for example, your organization blocks it), Hawkins
  skips that region and lists it in one short note. It is not counted as a failure.
- If part of the audit failed for another reason, a warning shows above the table.
- Hawkins has no built-in checks. You decide what counts as waste in **Audit rules**.

**Audit rules**
- A rule has:
  - a resource type, such as `AWS::EC2::Volume` (any CloudFormation type),
  - the regions to look in (empty means the **Regions** setting on the Audit page),
  - conditions on the resource's properties, and whether all or any must pass,
  - the properties to show with each finding.
- Example conditions:
  - `VolumeType` equals `gp2`
  - `Tags[Key=Owner].Value` is missing
  - `CreateTime` is older than `90` days
- **Create rule:** start blank, or from a template. Templates are only starting points; change them as you like.
- **Sample:** pick a type and Hawkins reads up to 25 real resources of it (first picked profile, the profile's region or a sample region you set). This only reads. Samples stay in memory, never on disk.
- **Conditions:** pick a field from the sample, a check, and a value. Fields show how often they are set; values show how often they appear. Tags show as plain fields, such as "Tag Owner".
- Click a sampled resource to see its properties. **Add** turns a value into a condition. **Show** adds it to each finding.
- Every change is tested on the sample at once: "Matches N of M sampled", and a Finding or No match per resource. No AWS call.
- Hawkins tells you when a field comes only from a full read, or when full reads are not needed.
- The rule reads as one sentence, such as "EC2 Volume where VolumeType equals gp2". An empty name uses it.
- Select a rule in the list to edit, duplicate, delete, or move it.
- Hawkins asks before you leave a page with unsaved changes.

### Refresh

Pages load only when you open them, and only when their inputs change.
Press **Refresh** to load fresh data. "Last updated" shows when the data was loaded (UTC time).

### Export CSV

Every table has **Export CSV**. It saves one file with all picked profiles to `~/Downloads`.
It never overwrites a file. The message at the top has a **Show in Finder** link.

### Where Hawkins saves your settings

- Audit rules: `~/Library/Application Support/Hawkins/audit.json`
- Saved queries: `~/Library/Application Support/Hawkins/queries.json`

If a file cannot be read, Hawkins tells you and does not overwrite it.
You can move the bad file aside (to `.bak`) and start fresh.

## AWS permissions

Read-only access is enough:

- Cost: `ce:GetCostAndUsage`, `ce:GetDimensionValues`, `ce:GetTags`
- Budgets: `budgets:ViewBudget`
- Account: `sts:GetCallerIdentity`, `ec2:DescribeRegions`
- Audit: `cloudcontrol:ListResources`, `cloudcontrol:GetResource`,
  `cloudformation:ListTypes`, `cloudformation:DescribeType`,
  plus read access for each resource type your rules use

If a call is not allowed, Hawkins shows which one failed.

## Build from source

```sh
cargo install dioxus-cli --version 0.7.9
dx serve -p hawkins-app --platform desktop          # run locally
dx bundle --macos --release -p hawkins-app --package-types macos \
  --target aarch64-apple-darwin --out-dir target/bundle   # gives target/bundle/Hawkins.app
```

Checks: `cargo clippy --workspace --all-targets`, `cargo test --workspace`,
`cargo doc --workspace --no-deps`, `cargo deny check`.

## License

MIT
