//! Column charts drawn as SVG in Rust. No JavaScript chart library.
//!
//! The chart measures its own width (`onresize`) and lays out in real pixels, so marks keep
//! their size: columns at most 24px wide, 4px rounded tops, square at the baseline, a 2px
//! gap between stacked parts, and hairline grid lines. Colors are the shadcn chart
//! variables (`--chart-1` to `--chart-5`, `--chart-other`) from `tailwind.css`.
//! Hovering a column shows a tooltip with every part and the total.
//!
//! Money stays in [`Usd`]; floats are used only for pixel positions.

use dioxus::prelude::*;
use hawkins_core::Usd;

/// Plot height in pixels, without the axis labels below it.
const PLOT_HEIGHT: f64 = 220.0;
/// Space above the top grid line, so its label is not cut off.
const TOP: f64 = 8.0;
/// Space below the plot for the period labels.
const BOTTOM: f64 = 24.0;
/// Space right of the last column.
const RIGHT: f64 = 4.0;
/// Widest a column may be.
const MAX_BAR: f64 = 24.0;
/// Rounded corner radius at the top of a column.
const RADIUS: f64 = 4.0;
/// Gap between stacked parts, in the card color.
const GAP: f64 = 2.0;
/// Rough width of one tick label character at 11px.
const CHAR_WIDTH: f64 = 6.5;
/// Least room each period label gets before labels are skipped.
const LABEL_ROOM: f64 = 64.0;
/// Grid lines above zero, roughly.
const TICKS: i64 = 4;
const MICROS_PER_DOLLAR: i64 = 1_000_000;

/// One stacked part of every column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Series {
    /// Shown in the legend and tooltip.
    pub(crate) name: String,
    /// A CSS color, such as `var(--chart-1)`.
    pub(crate) color: String,
    /// One value per period. Values below zero draw nothing.
    pub(crate) values: Vec<Usd>,
}

/// The CSS color for the series in slot `index` (0 based), or the "Other" color.
pub(crate) fn slot_color(index: Option<usize>) -> String {
    match index {
        Some(i) => format!("var(--chart-{})", i + 1),
        None => "var(--chart-other)".to_owned(),
    }
}

/// One period on the x axis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Period {
    /// Short text under the column.
    pub(crate) tick: String,
    /// Longer text at the top of the tooltip.
    pub(crate) title: String,
}

/// A column chart. With more than one series the columns are stacked, the first series
/// at the bottom, and a legend is shown.
#[component]
pub(crate) fn ColumnChart(
    periods: Vec<Period>,
    series: Vec<Series>,
    /// Draws the last column lighter, for a period that is not over yet.
    #[props(default = false)]
    partial_last: bool,
    /// Read by screen readers.
    #[props(into)]
    label: String,
    /// Called with the period index when a column is clicked. Columns look clickable only
    /// when this is set.
    #[props(optional)]
    on_select: Option<EventHandler<usize>>,
) -> Element {
    let clickable = on_select.is_some();
    let mut width = use_signal(|| 0.0_f64);
    let mut hovered = use_signal(|| None::<usize>);

    let totals = column_totals(&series, periods.len());
    let peak = totals.iter().copied().max().unwrap_or(Usd::ZERO);
    let axis = Axis::fit(peak);
    let tick_labels: Vec<String> = axis.ticks().into_iter().map(compact_usd).collect();
    let longest = tick_labels.iter().map(String::len).max().unwrap_or(1);
    let left = to_f64(longest) * CHAR_WIDTH + 10.0;

    let w = width();
    let plot_w = (w - left - RIGHT).max(0.0);
    let count = periods.len().max(1);
    let slot = plot_w / to_f64(count);
    let bar = (slot * 0.6).clamp(1.0, MAX_BAR);
    let base = TOP + PLOT_HEIGHT;
    let height = base + BOTTOM;
    let label_every = {
        let fit = usize::try_from(fit_count((plot_w / LABEL_ROOM).floor())).unwrap_or(1).max(1);
        periods.len().div_ceil(fit).max(1)
    };
    let center = |i: usize| left + slot * to_f64(i) + slot / 2.0;
    let y_of = |value: Usd| base - PLOT_HEIGHT * axis.share(value);

    let tooltip = hovered().and_then(|i| periods.get(i).map(|p| (i, p.clone())));

    rsx! {
        div { class: "flex flex-col gap-3",
            div {
                class: "relative w-full",
                onresize: move |e: Event<ResizeData>| {
                    if let Ok(size) = e.get_content_box_size() {
                        width.set(size.width);
                    }
                },
                onmouseleave: move |_| hovered.set(None),
                svg {
                    width: "100%",
                    height: "{height}",
                    role: "img",
                    "aria-label": "{label}",
                    if w > 0.0 {
                        // Grid lines and their labels.
                        for (value, text) in axis.ticks().into_iter().zip(tick_labels.iter()) {
                            g { key: "{value.micros()}",
                                line {
                                    x1: "{left}",
                                    x2: "{w - RIGHT}",
                                    y1: "{y_of(value).round() + 0.5}",
                                    y2: "{y_of(value).round() + 0.5}",
                                    style: "stroke: var(--border)",
                                    stroke_width: "1",
                                }
                                text {
                                    x: "{left - 8.0}",
                                    y: "{y_of(value) + 4.0}",
                                    text_anchor: "end",
                                    class: "fill-muted-foreground text-[11px] tabular-nums",
                                    "{text}"
                                }
                            }
                        }
                        // Hover band behind the hovered column.
                        if let Some((i, _)) = &tooltip {
                            rect {
                                x: "{left + slot * to_f64(*i)}",
                                y: "{TOP}",
                                width: "{slot}",
                                height: "{PLOT_HEIGHT}",
                                style: "fill: var(--muted)",
                            }
                        }
                        // Columns.
                        for i in 0..periods.len() {
                            g {
                                key: "c{i}",
                                style: if partial_last && i + 1 == periods.len() { "opacity: 0.5" } else { "" },
                                for part in stack(&series, i, &axis) {
                                    path {
                                        key: "{part.series}",
                                        d: "{column_path(center(i) - bar / 2.0, base - part.top, bar, part.top - part.bottom, part.rounded, part.gap)}",
                                        style: "fill: {part.color}",
                                    }
                                }
                            }
                        }
                        // Period labels.
                        for (i, period) in periods.iter().enumerate() {
                            if i % label_every == 0 {
                                text {
                                    key: "l{i}",
                                    x: "{center(i)}",
                                    y: "{base + 16.0}",
                                    text_anchor: "middle",
                                    class: "fill-muted-foreground text-[11px]",
                                    "{period.tick}"
                                }
                            }
                        }
                        // Hover targets: the whole slot, bigger than the column.
                        for i in 0..periods.len() {
                            rect {
                                key: "h{i}",
                                x: "{left + slot * to_f64(i)}",
                                y: "0",
                                width: "{slot}",
                                height: "{base}",
                                fill: "transparent",
                                style: if clickable { "cursor: pointer" } else { "" },
                                onmouseenter: move |_| hovered.set(Some(i)),
                                onclick: move |_| {
                                    if let Some(handler) = &on_select {
                                        handler.call(i);
                                    }
                                },
                            }
                        }
                    }
                }
                if let Some((i, period)) = tooltip {
                    Tooltip {
                        x: center(i),
                        flip: center(i) > w / 2.0,
                        title: period.title,
                        rows: series
                            .iter()
                            .filter_map(|s| s.values.get(i).map(|v| (s.name.clone(), s.color.clone(), *v)))
                            .filter(|(_, _, v)| *v != Usd::ZERO)
                            .collect::<Vec<_>>(),
                        total: (series.len() > 1).then(|| totals.get(i).copied().unwrap_or(Usd::ZERO)),
                    }
                }
            }
            if series.len() > 1 {
                div { class: "flex flex-wrap gap-x-4 gap-y-1",
                    for s in &series {
                        span { key: "{s.name}", class: "flex max-w-64 items-center gap-1.5 text-xs",
                            span { class: "size-2.5 shrink-0 rounded-[2px]", style: "background: {s.color}" }
                            span { class: "truncate", title: "{s.name}", "{s.name}" }
                        }
                    }
                }
            }
        }
    }
}

/// shadcn's chart tooltip: a small bordered panel with a swatch per row.
#[component]
fn Tooltip(x: f64, flip: bool, title: String, rows: Vec<(String, String, Usd)>, total: Option<Usd>) -> Element {
    let shift = if flip { "translateX(calc(-100% - 12px))" } else { "translateX(12px)" };
    rsx! {
        div {
            class: "pointer-events-none absolute top-2 z-20 grid min-w-40 max-w-80 gap-1.5 rounded-lg border bg-background px-2.5 py-1.5 text-xs shadow-xl",
            style: "left: {x}px; transform: {shift}",
            div { class: "font-medium", "{title}" }
            if rows.is_empty() {
                div { class: "text-muted-foreground", "No cost" }
            }
            for (name, color, value) in rows {
                div { key: "{name}", class: "flex items-center gap-2",
                    span { class: "size-2.5 shrink-0 rounded-[2px]", style: "background: {color}" }
                    span { class: "flex-1 truncate text-muted-foreground", "{name}" }
                    span { class: "font-mono font-medium tabular-nums text-foreground", "{value}" }
                }
            }
            if let Some(total) = total {
                div { class: "flex items-center justify-between gap-2 border-t pt-1.5",
                    span { class: "text-muted-foreground", "Total" }
                    span { class: "font-mono font-medium tabular-nums text-foreground", "{total}" }
                }
            }
        }
    }
}

/// One stacked part of one column, in pixels above the baseline.
struct Part {
    series: usize,
    color: String,
    bottom: f64,
    top: f64,
    rounded: bool,
    gap: bool,
}

/// The positive parts of column `i`, bottom up. Only the top part is rounded; every part
/// above the first leaves a gap below it.
fn stack(series: &[Series], i: usize, axis: &Axis) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut sum = Usd::ZERO;
    for (index, s) in series.iter().enumerate() {
        let Some(value) = s.values.get(i).copied().filter(|v| *v > Usd::ZERO) else { continue };
        let next = sum.checked_add(value).unwrap_or(sum);
        let bottom = PLOT_HEIGHT * axis.share(sum);
        let top = PLOT_HEIGHT * axis.share(next);
        sum = next;
        if top - bottom < 0.5 {
            continue;
        }
        let gap = !parts.is_empty();
        parts.push(Part { series: index, color: s.color.clone(), bottom, top, rounded: false, gap });
    }
    if let Some(last) = parts.last_mut() {
        last.rounded = true;
    }
    parts
}

/// A column part from its top-left corner. `rounded` rounds the two top corners; `gap`
/// trims [`GAP`] pixels off the bottom so the part below shows through.
fn column_path(left: f64, top: f64, width: f64, height: f64, rounded: bool, gap: bool) -> String {
    let height = if gap && height > GAP + 0.5 { height - GAP } else { height };
    let radius = if rounded { RADIUS.min(width / 2.0).min(height) } else { 0.0 };
    let (right, bottom) = (left + width, top + height);
    if radius <= 0.0 {
        return format!("M{left:.2},{top:.2}H{right:.2}V{bottom:.2}H{left:.2}Z");
    }
    format!(
        "M{left:.2},{bottom:.2}V{:.2}Q{left:.2},{top:.2} {:.2},{top:.2}H{:.2}Q{right:.2},{top:.2} {right:.2},{:.2}V{bottom:.2}Z",
        top + radius,
        left + radius,
        right - radius,
        top + radius,
    )
}

/// Sum of the positive values in each column.
fn column_totals(series: &[Series], count: usize) -> Vec<Usd> {
    (0..count)
        .map(|i| {
            series
                .iter()
                .filter_map(|s| s.values.get(i).copied())
                .filter(|v| *v > Usd::ZERO)
                .fold(Usd::ZERO, |sum, v| sum.checked_add(v).unwrap_or(sum))
        })
        .collect()
}

/// The y axis: zero up to a round top value, in round steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Axis {
    step: Usd,
    max: Usd,
}

impl Axis {
    /// Picks a step of 1, 2, or 5 times a power of ten, so about [`TICKS`] steps cover `peak`.
    fn fit(peak: Usd) -> Self {
        let peak = peak.micros().max(MICROS_PER_DOLLAR);
        let raw = ceil_div(peak, TICKS).max(1);
        let mut magnitude: i64 = 1;
        while magnitude.checked_mul(10).is_some_and(|m| m <= raw) {
            magnitude *= 10;
        }
        let step = [1, 2, 5, 10]
            .into_iter()
            .filter_map(|f| magnitude.checked_mul(f))
            .find(|s| *s >= raw)
            .unwrap_or(raw);
        let max = ceil_div(peak, step).saturating_mul(step);
        Self { step: Usd::from_micros(step), max: Usd::from_micros(max) }
    }

    /// Every grid value from zero to the top, both included.
    fn ticks(self) -> Vec<Usd> {
        let step = self.step.micros().max(1);
        let mut out = Vec::new();
        let mut value: i64 = 0;
        while value <= self.max.micros() {
            out.push(Usd::from_micros(value));
            let Some(next) = value.checked_add(step) else { break };
            value = next;
        }
        out
    }

    /// Where `value` sits between zero (0.0) and the top (1.0).
    fn share(self, value: Usd) -> f64 {
        let permille = Usd::share_permille(value.max(Usd::ZERO), self.max).unwrap_or(0).clamp(0, 1000);
        f64::from(i32::try_from(permille).unwrap_or(0)) / 1000.0
    }
}

/// A short money label for an axis: `$0`, `$40`, `$2.5K`, `$1.2M`, `$0.50`.
fn compact_usd(value: Usd) -> String {
    let cents = value.rounded_cents();
    let dollars = cents / 100;
    let short = |whole: i64, unit: i64, suffix: &str| {
        let tenths = whole * 10 / unit;
        if tenths % 10 == 0 { format!("${}{suffix}", tenths / 10) } else { format!("${}.{}{suffix}", tenths / 10, tenths % 10) }
    };
    if dollars >= 1_000_000 {
        short(dollars, 1_000_000, "M")
    } else if dollars >= 1_000 {
        short(dollars, 1_000, "K")
    } else if cents % 100 == 0 || dollars >= 10 {
        format!("${dollars}")
    } else {
        format!("${dollars}.{:02}", cents % 100)
    }
}

/// `a / b` rounded up, for positive `a` and `b`.
const fn ceil_div(a: i64, b: i64) -> i64 {
    a / b + if a % b == 0 { 0 } else { 1 }
}

/// A small count as a float, for pixel math.
fn to_f64(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// How many labels fit, from a whole non-negative float.
fn fit_count(fit: f64) -> u32 {
    // Count up instead of casting, so no float-to-int cast is needed.
    let mut n: u32 = 1;
    while n < 1000 && f64::from(n + 1) <= fit {
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dollars(n: i64) -> Usd {
        Usd::from_micros(n * MICROS_PER_DOLLAR)
    }

    #[test]
    fn axis_rounds_up_to_clean_steps() {
        let axis = Axis::fit(dollars(1234));
        assert_eq!((axis.step, axis.max), (dollars(500), dollars(1500)));
        assert_eq!(axis.ticks(), [dollars(0), dollars(500), dollars(1000), dollars(1500)]);
        let small = Axis::fit(Usd::ZERO);
        assert_eq!(small.max, dollars(1));
        assert!(Axis::fit(dollars(80)).ticks().len() <= 6);
    }

    #[test]
    fn axis_share_clamps() {
        let axis = Axis::fit(dollars(100));
        assert!((axis.share(dollars(50)) - 0.5).abs() < 0.001);
        assert!(axis.share(dollars(-5)).abs() < 0.001);
        assert!((axis.share(dollars(500)) - 1.0).abs() < 0.001);
    }

    #[test]
    fn compact_labels() {
        assert_eq!(compact_usd(Usd::ZERO), "$0");
        assert_eq!(compact_usd(dollars(40)), "$40");
        assert_eq!(compact_usd(dollars(2500)), "$2.5K");
        assert_eq!(compact_usd(dollars(20_000)), "$20K");
        assert_eq!(compact_usd(dollars(1_200_000)), "$1.2M");
        assert_eq!(compact_usd(Usd::from_micros(500_000)), "$0.50");
    }

    #[test]
    fn stack_rounds_only_the_top_and_gaps_the_rest() {
        let series = vec![
            Series { name: "a".into(), color: slot_color(Some(0)), values: vec![dollars(10)] },
            Series { name: "b".into(), color: slot_color(Some(1)), values: vec![dollars(-3)] },
            Series { name: "c".into(), color: slot_color(None), values: vec![dollars(10)] },
        ];
        let axis = Axis::fit(dollars(20));
        let parts = stack(&series, 0, &axis);
        let flags: Vec<(usize, bool, bool)> = parts.iter().map(|p| (p.series, p.rounded, p.gap)).collect();
        assert_eq!(flags, [(0, false, false), (2, true, true)]);
        assert_eq!(column_totals(&series, 1), [dollars(20)]);
    }

    #[test]
    fn label_count_without_casts() {
        assert_eq!(fit_count(1.0), 1);
        assert_eq!(fit_count(7.0), 7);
        assert_eq!(fit_count(0.0), 1);
    }
}
