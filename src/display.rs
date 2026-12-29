use crate::aws::{AdvisorData, PriceData};
use crate::cli::{Os, SortKey};
use anyhow::Result;
use prettytable::{Cell, Row, Table};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Write;

/// Built-in interruption rate labels, used as a fallback when the advisor
/// data does not include `ranges`.
const FALLBACK_INTERRUPTION_LABELS: [&str; 5] = ["<5%", "5-10%", "10-15%", "15-20%", ">20%"];

/// One row of spot instance data, built from the advisor data (and optionally
/// joined with price data) before rendering.
#[derive(Clone, Debug)]
pub struct SpotRow {
    pub instance_type: String,
    pub interruption: String,
    /// Raw interruption rate index; used for sorting and machine-readable output.
    pub interruption_index: Option<u8>,
    pub savings: Option<u8>,
    pub memory_gb: Option<f64>,
    pub cores: Option<u32>,
    pub linux_price: Option<String>,
    pub windows_price: Option<String>,
}

/// Builds the rows to display for a region (unsorted; see [`sort_rows`]).
///
/// Rows come only from the advisor data for the given region and OS; instances
/// that appear only in the price data are dropped (they have no advisor info).
/// Prices are joined by the instance type name (`size`) for that region.
/// A row is kept when `filters` is empty or any filter matches it.
pub fn build_rows(
    region: &str,
    filters: &[String],
    os: Os,
    advisor: &AdvisorData,
    price: Option<&PriceData>,
) -> Vec<SpotRow> {
    let price_map = price.map(|p| build_price_map(p, region));

    let mut rows = Vec::new();
    if let Some(os_instances) = advisor
        .spot_advisor
        .get(region)
        .and_then(|os_map| os_map.get(os.advisor_key()))
    {
        for (instance_name, entry) in os_instances {
            let mut active = filters.iter().filter(|f| !f.trim().is_empty()).peekable();
            if active.peek().is_some()
                && !active.any(|filter| matches_filter(instance_name, filter.trim()))
            {
                continue;
            }

            let specs = advisor.instance_types.get(instance_name);
            let (linux_price, windows_price) = price_map
                .as_ref()
                .and_then(|m| m.get(instance_name.as_str()))
                .cloned()
                .unwrap_or((None, None));

            rows.push(SpotRow {
                instance_type: instance_name.clone(),
                interruption: interruption_label(advisor, entry.rate_index),
                interruption_index: Some(entry.rate_index),
                savings: Some(entry.savings),
                memory_gb: specs.and_then(|s| s.ram_gb),
                cores: specs.and_then(|s| s.cores),
                linux_price,
                windows_price,
            });
        }
    }

    rows
}

/// Sorts rows in place according to the given key. Ties always fall back to
/// the name order (family, cores, memory, name).
pub fn sort_rows(rows: &mut [SpotRow], key: SortKey, os: Os) {
    match key {
        SortKey::Name => rows.sort_by(name_order),
        SortKey::Savings => {
            rows.sort_by(|a, b| b.savings.cmp(&a.savings).then_with(|| name_order(a, b)))
        }
        SortKey::Interruption => rows.sort_by(|a, b| {
            a.interruption_index
                .cmp(&b.interruption_index)
                .then_with(|| b.savings.cmp(&a.savings))
                .then_with(|| name_order(a, b))
        }),
        SortKey::Price => rows.sort_by(|a, b| {
            cmp_price(price_for(a, os), price_for(b, os)).then_with(|| name_order(a, b))
        }),
    }
}

/// Machine-readable representation of one row. Prices are carried by
/// [`PricedOutputRow`], which flattens this struct, so the price fields only
/// appear when `--spot-price` is set.
#[derive(Debug, Serialize)]
pub struct OutputRow {
    pub instance_type: String,
    pub region: String,
    pub os: String,
    pub interruption: String,
    pub interruption_index: Option<u8>,
    pub savings_percent: Option<u8>,
    pub memory_gb: Option<f64>,
    pub cores: Option<u32>,
}

/// [`OutputRow`] plus spot prices (numbers, or null when unparsable/missing).
#[derive(Debug, Serialize)]
pub struct PricedOutputRow {
    #[serde(flatten)]
    pub base: OutputRow,
    pub linux_spot_price: Option<f64>,
    pub windows_spot_price: Option<f64>,
}

impl OutputRow {
    fn from_row(row: &SpotRow, region: &str, os: Os) -> Self {
        Self {
            instance_type: row.instance_type.clone(),
            region: region.to_string(),
            os: os.as_str().to_string(),
            interruption: row.interruption.clone(),
            interruption_index: row.interruption_index,
            savings_percent: row.savings,
            memory_gb: row.memory_gb,
            cores: row.cores,
        }
    }

    fn with_prices(self, row: &SpotRow) -> PricedOutputRow {
        PricedOutputRow {
            base: self,
            linux_spot_price: parse_price(&row.linux_price),
            windows_spot_price: parse_price(&row.windows_price),
        }
    }
}

/// Field names shared by the JSON objects and the CSV header.
const CSV_BASE_FIELDS: [&str; 8] = [
    "instance_type",
    "region",
    "os",
    "interruption",
    "interruption_index",
    "savings_percent",
    "memory_gb",
    "cores",
];

/// Writes the rows as a pretty JSON array.
pub fn write_json(
    rows: &[SpotRow],
    region: &str,
    os: Os,
    show_price: bool,
    mut w: impl Write,
) -> Result<()> {
    if show_price {
        let out: Vec<PricedOutputRow> = rows
            .iter()
            .map(|row| OutputRow::from_row(row, region, os).with_prices(row))
            .collect();
        serde_json::to_writer_pretty(&mut w, &out)?;
    } else {
        let out: Vec<OutputRow> = rows
            .iter()
            .map(|row| OutputRow::from_row(row, region, os))
            .collect();
        serde_json::to_writer_pretty(&mut w, &out)?;
    }
    writeln!(w)?;
    Ok(())
}

/// Writes the rows as CSV (RFC 4180): a header row, then one line per row.
/// Missing values are written as empty fields.
pub fn write_csv(
    rows: &[SpotRow],
    region: &str,
    os: Os,
    show_price: bool,
    mut w: impl Write,
) -> Result<()> {
    let mut header: Vec<&str> = CSV_BASE_FIELDS.to_vec();
    if show_price {
        header.extend(["linux_spot_price", "windows_spot_price"]);
    }
    write_csv_record(&mut w, header.iter().map(|s| s.to_string()))?;

    for row in rows {
        let mut fields = vec![
            row.instance_type.clone(),
            region.to_string(),
            os.as_str().to_string(),
            row.interruption.clone(),
            opt_to_string(row.interruption_index),
            opt_to_string(row.savings),
            opt_to_string(row.memory_gb),
            opt_to_string(row.cores),
        ];
        if show_price {
            fields.push(opt_to_string(parse_price(&row.linux_price)));
            fields.push(opt_to_string(parse_price(&row.windows_price)));
        }
        write_csv_record(&mut w, fields.into_iter())?;
    }
    Ok(())
}

fn write_csv_record(w: &mut impl Write, fields: impl Iterator<Item = String>) -> Result<()> {
    let line: Vec<String> = fields.map(|f| csv_escape(&f)).collect();
    writeln!(w, "{}", line.join(","))?;
    Ok(())
}

/// Quotes a CSV field when it contains a comma, double quote, CR or LF,
/// doubling any embedded double quotes (RFC 4180).
fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn opt_to_string<T: ToString>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// Parses a price string such as "0.0431"; values like "N/A" or "N/A*" give None.
fn parse_price(price: &Option<String>) -> Option<f64> {
    price
        .as_deref()
        .and_then(|p| p.trim().parse::<f64>().ok())
        .filter(|p| p.is_finite())
}

/// Spot price of the row for the given OS.
fn price_for(row: &SpotRow, os: Os) -> Option<f64> {
    match os {
        Os::Linux => parse_price(&row.linux_price),
        Os::Windows => parse_price(&row.windows_price),
    }
}

/// Ascending price order with missing/unparsable prices last.
fn cmp_price(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
    }
}

/// Default order: family (string), then cores, then memory, then full name.
fn name_order(a: &SpotRow, b: &SpotRow) -> Ordering {
    family(&a.instance_type)
        .cmp(family(&b.instance_type))
        .then_with(|| a.cores.cmp(&b.cores))
        .then_with(|| cmp_option_f64(a.memory_gb, b.memory_gb))
        .then_with(|| a.instance_type.cmp(&b.instance_type))
}

/// Renders the rows into a table.
pub fn render_table(rows: &[SpotRow], region: &str, os: Os, show_price: bool) -> Table {
    let mut table = Table::new();

    let mut headers = vec![
        Cell::new("Instance Type"),
        Cell::new("Region"),
        Cell::new("OS"),
        Cell::new("Interruption Rate"),
        Cell::new("Memory (GB)"),
        Cell::new("Cores"),
    ];
    if show_price {
        headers.push(Cell::new("Linux Spot Price"));
        headers.push(Cell::new("Windows Spot Price"));
    }
    headers.push(Cell::new("Savings"));
    table.add_row(Row::new(headers));

    for row in rows {
        let mut cells = vec![
            Cell::new(&row.instance_type),
            Cell::new(region),
            Cell::new(os.as_str()),
            Cell::new(&row.interruption),
            Cell::new(&format_memory(row.memory_gb)),
            Cell::new(&format_cores(row.cores)),
        ];
        if show_price {
            cells.push(Cell::new(row.linux_price.as_deref().unwrap_or("N/A")));
            cells.push(Cell::new(row.windows_price.as_deref().unwrap_or("N/A")));
        }
        cells.push(Cell::new(&format_savings(row.savings)));
        table.add_row(Row::new(cells));
    }

    table
}

/// Writes the rows as a table.
pub fn write_table(
    rows: &[SpotRow],
    region: &str,
    os: Os,
    show_price: bool,
    mut w: impl Write,
) -> Result<()> {
    render_table(rows, region, os, show_price).print(&mut w)?;
    Ok(())
}

/// Whether the price data has an entry for the region.
pub fn price_has_region(price: &PriceData, region: &str) -> bool {
    price.config.regions.iter().any(|r| r.region == region)
}

/// Builds a map of instance type name -> (linux price, windows price) for a region.
fn build_price_map<'a>(
    price: &'a PriceData,
    region: &str,
) -> HashMap<&'a str, (Option<String>, Option<String>)> {
    let mut map = HashMap::new();
    for region_data in &price.config.regions {
        if region_data.region != region {
            continue;
        }
        for instance_type in &region_data.instance_types {
            for size in &instance_type.sizes {
                let mut linux_price = None;
                let mut windows_price = None;
                for column in &size.value_columns {
                    let usd = column.prices.as_ref().and_then(|p| p.usd.clone());
                    match column.name.as_str() {
                        "linux" => linux_price = usd,
                        "mswin" => windows_price = usd,
                        _ => {}
                    }
                }
                map.insert(size.size.as_str(), (linux_price, windows_price));
            }
        }
    }
    map
}

/// Returns the interruption rate label for the given index, using the advisor
/// `ranges` when available and falling back to built-in labels otherwise.
fn interruption_label(advisor: &AdvisorData, rate_index: u8) -> String {
    if let Some(ranges) = &advisor.ranges
        && let Some(range) = ranges.iter().find(|r| r.index == rate_index)
    {
        return range.label.clone();
    }
    FALLBACK_INTERRUPTION_LABELS
        .get(rate_index as usize)
        .copied()
        .unwrap_or(">20%")
        .to_string()
}

/// Case-insensitive filter: matches if the filter equals the family (part
/// before the first '.'), the size (part after the first '.'), or the full
/// instance type name.
fn matches_filter(instance_type: &str, filter: &str) -> bool {
    if instance_type.eq_ignore_ascii_case(filter) {
        return true;
    }
    let (family, size) = instance_type
        .split_once('.')
        .map_or((instance_type, ""), |(family, size)| (family, size));
    family.eq_ignore_ascii_case(filter) || size.eq_ignore_ascii_case(filter)
}

/// Returns the family part (before the first '.') of an instance type name.
fn family(instance_type: &str) -> &str {
    instance_type
        .split_once('.')
        .map_or(instance_type, |(family, _)| family)
}

fn cmp_option_f64(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
    }
}

/// Formats memory in GB: whole numbers as "8.0", otherwise full precision
/// ("3.75", "0.5"). Missing values render as "N/A".
fn format_memory(memory_gb: Option<f64>) -> String {
    match memory_gb {
        Some(gb) if gb.fract() == 0.0 => format!("{gb:.1}"),
        Some(gb) => gb.to_string(),
        None => "N/A".to_string(),
    }
}

fn format_cores(cores: Option<u32>) -> String {
    cores.map_or_else(|| "N/A".to_string(), |c| c.to_string())
}

fn format_savings(savings: Option<u8>) -> String {
    savings.map_or_else(|| "N/A".to_string(), |s| format!("{s}%"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn advisor_fixture() -> AdvisorData {
        serde_json::from_value(json!({
            "instance_types": {
                "m5.large": {"emr": false, "cores": 2, "ram_gb": 8.0},
                "m5.xlarge": {"emr": false, "cores": 4, "ram_gb": 16.0},
                "m5.2xlarge": {"emr": false, "cores": 8, "ram_gb": 32.0},
                "m5.12xlarge": {"emr": true, "cores": 48, "ram_gb": 192.0},
                "m5a.large": {"emr": false, "cores": 2, "ram_gb": 8.0},
                "t3.medium": {"emr": false, "cores": 2, "ram_gb": 4.0}
            },
            "ranges": [
                {"index": 0, "label": "<5%", "dots": 0, "max": 5},
                {"index": 1, "label": "5-10%", "dots": 1, "max": 11}
            ],
            "spot_advisor": {
                "us-east-1": {
                    "Linux": {
                        "m5.large": {"r": 0, "s": 80},
                        "m5.xlarge": {"r": 1, "s": 78},
                        "m5.2xlarge": {"r": 0, "s": 75},
                        "m5.12xlarge": {"r": 1, "s": 70},
                        "m5a.large": {"r": 0, "s": 81},
                        "t3.medium": {"r": 3, "s": 65}
                    },
                    "Windows": {
                        "m5.large": {"r": 1, "s": 40},
                        "t3.medium": {"r": 0, "s": 30}
                    }
                }
            },
            "global_rate": "<10%"
        }))
        .unwrap()
    }

    fn price_fixture() -> PriceData {
        serde_json::from_value(json!({
            "config": {
                "regions": [
                    {
                        "region": "us-east-1",
                        "instanceTypes": [
                            {
                                "type": "generalCurrentGen",
                                "sizes": [
                                    {
                                        "size": "m5.large",
                                        "valueColumns": [
                                            {"name": "linux", "prices": {"USD": "0.045"}},
                                            {"name": "mswin", "prices": {"USD": "0.145"}}
                                        ]
                                    },
                                    {
                                        "size": "priceonly.nano",
                                        "valueColumns": [
                                            {"name": "linux", "prices": {"USD": "0.001"}}
                                        ]
                                    }
                                ]
                            }
                        ]
                    }
                ]
            }
        }))
        .unwrap()
    }

    /// Builds Linux rows with an optional single filter, sorted by name.
    fn build(
        region: &str,
        filter: Option<&str>,
        advisor: &AdvisorData,
        price: Option<&PriceData>,
    ) -> Vec<SpotRow> {
        let filters: Vec<String> = filter.into_iter().map(String::from).collect();
        let mut rows = build_rows(region, &filters, Os::Linux, advisor, price);
        sort_rows(&mut rows, SortKey::Name, Os::Linux);
        rows
    }

    fn names(rows: &[SpotRow]) -> Vec<&str> {
        rows.iter().map(|r| r.instance_type.as_str()).collect()
    }

    #[test]
    fn test_build_rows_all_sorted() {
        let advisor = advisor_fixture();
        let rows = build("us-east-1", None, &advisor, None);
        // Family (string), then cores, then memory, then name
        assert_eq!(
            names(&rows),
            vec![
                "m5.large",
                "m5.xlarge",
                "m5.2xlarge",
                "m5.12xlarge",
                "m5a.large",
                "t3.medium"
            ]
        );
    }

    #[test]
    fn test_build_rows_filter_family() {
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("m5"), &advisor, None);
        assert_eq!(
            names(&rows),
            vec!["m5.large", "m5.xlarge", "m5.2xlarge", "m5.12xlarge"]
        );
    }

    #[test]
    fn test_build_rows_filter_family_case_insensitive() {
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("M5"), &advisor, None);
        assert_eq!(
            names(&rows),
            vec!["m5.large", "m5.xlarge", "m5.2xlarge", "m5.12xlarge"]
        );
    }

    #[test]
    fn test_build_rows_filter_family_does_not_match_other_family() {
        // "m5" must NOT match "m5a.large"
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("m5"), &advisor, None);
        assert!(!names(&rows).contains(&"m5a.large"));

        let rows = build("us-east-1", Some("m5a"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5a.large"]);
    }

    #[test]
    fn test_build_rows_filter_size_does_not_match_partial_size() {
        // "large" must NOT match "xlarge"
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("large"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5.large", "m5a.large"]);

        let rows = build("us-east-1", Some("xlarge"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5.xlarge"]);

        let rows = build("us-east-1", Some("LARGE"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5.large", "m5a.large"]);
    }

    #[test]
    fn test_build_rows_filter_full_name() {
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("m5.large"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5.large"]);

        let rows = build("us-east-1", Some("M5.Large"), &advisor, None);
        assert_eq!(names(&rows), vec!["m5.large"]);

        let rows = build("us-east-1", Some("nonexistent"), &advisor, None);
        assert!(rows.is_empty());
    }

    #[test]
    fn test_build_rows_unknown_region_is_empty() {
        let advisor = advisor_fixture();
        let rows = build("eu-west-1", None, &advisor, None);
        assert!(rows.is_empty());
    }

    #[test]
    fn test_build_rows_price_join() {
        let advisor = advisor_fixture();
        let price = price_fixture();
        let rows = build("us-east-1", Some("m5.large"), &advisor, Some(&price));
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.linux_price.as_deref(), Some("0.045"));
        assert_eq!(row.windows_price.as_deref(), Some("0.145"));

        // Instances without price data get None
        let rows = build("us-east-1", Some("m5.xlarge"), &advisor, Some(&price));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].linux_price, None);
        assert_eq!(rows[0].windows_price, None);
    }

    #[test]
    fn test_build_rows_excludes_price_only_instances() {
        // "priceonly.nano" exists only in the price data and must be dropped
        let advisor = advisor_fixture();
        let price = price_fixture();
        let rows = build("us-east-1", None, &advisor, Some(&price));
        assert!(!names(&rows).contains(&"priceonly.nano"));
        assert_eq!(rows.len(), 6);
    }

    #[test]
    fn test_build_rows_uses_ranges_label() {
        let advisor = advisor_fixture();
        let rows = build("us-east-1", Some("m5.large"), &advisor, None);
        // Label comes from `ranges`
        assert_eq!(rows[0].interruption, "<5%");
        assert_eq!(rows[0].interruption_index, Some(0));
        assert_eq!(rows[0].savings, Some(80));
        assert_eq!(rows[0].memory_gb, Some(8.0));
        assert_eq!(rows[0].cores, Some(2));
    }

    #[test]
    fn test_build_rows_fallback_label_when_index_not_in_ranges() {
        let advisor = advisor_fixture();
        // t3.medium has r=3 which is not covered by the fixture ranges -> built-in label
        let rows = build("us-east-1", Some("t3.medium"), &advisor, None);
        assert_eq!(rows[0].interruption, "15-20%");
    }

    #[test]
    fn test_build_rows_fallback_labels_when_ranges_missing() {
        let advisor: AdvisorData = serde_json::from_value(json!({
            "spot_advisor": {
                "us-east-1": {
                    "Linux": {
                        "m5.large": {"r": 0, "s": 80},
                        "m5.xlarge": {"r": 4, "s": 50}
                    }
                }
            }
        }))
        .unwrap();
        assert!(advisor.ranges.is_none());

        let rows = build("us-east-1", Some("m5.large"), &advisor, None);
        assert_eq!(rows[0].interruption, "<5%");
        // Missing instance_types -> specs are None
        assert_eq!(rows[0].memory_gb, None);
        assert_eq!(rows[0].cores, None);

        let rows = build("us-east-1", Some("m5.xlarge"), &advisor, None);
        assert_eq!(rows[0].interruption, ">20%");
    }

    #[test]
    fn test_format_memory() {
        assert_eq!(format_memory(Some(8.0)), "8.0");
        assert_eq!(format_memory(Some(16.0)), "16.0");
        assert_eq!(format_memory(Some(3.75)), "3.75");
        assert_eq!(format_memory(Some(0.5)), "0.5");
        assert_eq!(format_memory(None), "N/A");
    }

    #[test]
    fn test_render_table() {
        let advisor = advisor_fixture();
        let price = price_fixture();
        let rows = build("us-east-1", None, &advisor, Some(&price));

        let table = render_table(&rows, "us-east-1", Os::Linux, true);
        // header row + one row per instance
        assert_eq!(table.len(), rows.len() + 1);

        let table = render_table(&rows, "us-east-1", Os::Linux, false);
        assert_eq!(table.len(), rows.len() + 1);
    }

    fn row(
        name: &str,
        idx: u8,
        savings: u8,
        linux: Option<&str>,
        windows: Option<&str>,
    ) -> SpotRow {
        SpotRow {
            instance_type: name.to_string(),
            interruption: String::new(),
            interruption_index: Some(idx),
            savings: Some(savings),
            memory_gb: None,
            cores: None,
            linux_price: linux.map(String::from),
            windows_price: windows.map(String::from),
        }
    }

    #[test]
    fn test_build_rows_windows_os() {
        let advisor = advisor_fixture();
        let mut rows = build_rows("us-east-1", &[], Os::Windows, &advisor, None);
        sort_rows(&mut rows, SortKey::Name, Os::Windows);
        assert_eq!(names(&rows), vec!["m5.large", "t3.medium"]);
        assert_eq!(rows[0].savings, Some(40));
        assert_eq!(rows[0].interruption, "5-10%");
        // Specs still come from instance_types
        assert_eq!(rows[0].cores, Some(2));
    }

    #[test]
    fn test_build_rows_multiple_filters_match_any() {
        let advisor = advisor_fixture();
        let filters = vec![
            "m5a".to_string(),
            "t3.medium".to_string(),
            "xlarge".to_string(),
        ];
        let mut rows = build_rows("us-east-1", &filters, Os::Linux, &advisor, None);
        sort_rows(&mut rows, SortKey::Name, Os::Linux);
        assert_eq!(names(&rows), vec!["m5.xlarge", "m5a.large", "t3.medium"]);
    }

    #[test]
    fn test_sort_savings_desc_with_name_tiebreak() {
        let mut rows = vec![
            row("c5.large", 0, 70, None, None),
            row("b5.large", 0, 70, None, None),
            row("a5.large", 0, 60, None, None),
            row("d5.large", 0, 90, None, None),
        ];
        sort_rows(&mut rows, SortKey::Savings, Os::Linux);
        assert_eq!(
            names(&rows),
            vec!["d5.large", "b5.large", "c5.large", "a5.large"]
        );
    }

    #[test]
    fn test_sort_interruption_then_savings() {
        let mut rows = vec![
            row("a.large", 2, 90, None, None),
            row("b.large", 0, 50, None, None),
            row("c.large", 0, 70, None, None),
        ];
        sort_rows(&mut rows, SortKey::Interruption, Os::Linux);
        assert_eq!(names(&rows), vec!["c.large", "b.large", "a.large"]);
    }

    #[test]
    fn test_sort_price_ascending_na_last_per_os() {
        let mut rows = vec![
            row("a.large", 0, 0, Some("N/A*"), Some("0.3")),
            row("b.large", 0, 0, Some("0.2"), None),
            row("c.large", 0, 0, Some("0.1"), Some("0.5")),
            row("d.large", 0, 0, None, Some("0.1")),
        ];
        sort_rows(&mut rows, SortKey::Price, Os::Linux);
        assert_eq!(
            names(&rows),
            vec!["c.large", "b.large", "a.large", "d.large"]
        );

        sort_rows(&mut rows, SortKey::Price, Os::Windows);
        assert_eq!(
            names(&rows),
            vec!["d.large", "a.large", "c.large", "b.large"]
        );
    }

    #[test]
    fn test_build_rows_ignores_empty_filters() {
        let advisor = advisor_fixture();
        let filters = vec!["m5a".to_string(), "".to_string()];
        let rows = build_rows("us-east-1", &filters, Os::Linux, &advisor, None);
        assert_eq!(names(&rows), vec!["m5a.large"]);

        let rows = build_rows("us-east-1", &["".to_string()], Os::Linux, &advisor, None);
        assert_eq!(rows.len(), 6);
    }

    #[test]
    fn test_price_has_region() {
        let price = price_fixture();
        assert!(price_has_region(&price, "us-east-1"));
        assert!(!price_has_region(&price, "mx-central-1"));
    }

    #[test]
    fn test_parse_price() {
        assert_eq!(parse_price(&Some("0.0431".to_string())), Some(0.0431));
        assert_eq!(parse_price(&Some("N/A".to_string())), None);
        assert_eq!(parse_price(&Some("N/A*".to_string())), None);
        assert_eq!(parse_price(&None), None);
    }

    #[test]
    fn test_write_json_shape() {
        let advisor = advisor_fixture();
        let price = price_fixture();
        let rows = build("us-east-1", Some("m5.large"), &advisor, Some(&price));

        let mut buf = Vec::new();
        write_json(&rows, "us-east-1", Os::Linux, true, &mut buf).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            value,
            json!([{
                "instance_type": "m5.large",
                "region": "us-east-1",
                "os": "linux",
                "interruption": "<5%",
                "interruption_index": 0,
                "savings_percent": 80,
                "memory_gb": 8.0,
                "cores": 2,
                "linux_spot_price": 0.045,
                "windows_spot_price": 0.145
            }])
        );

        // Without --spot-price, price fields are omitted
        let mut buf = Vec::new();
        write_json(&rows, "us-east-1", Os::Linux, false, &mut buf).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert!(value[0].get("linux_spot_price").is_none());
    }

    #[test]
    fn test_write_csv() {
        let rows = vec![row("m5.large", 0, 80, Some("0.045"), Some("N/A*"))];
        let mut buf = Vec::new();
        write_csv(&rows, "us-east-1", Os::Linux, true, &mut buf).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "instance_type,region,os,interruption,interruption_index,savings_percent,memory_gb,cores,linux_spot_price,windows_spot_price\n\
             m5.large,us-east-1,linux,,0,80,,,0.045,\n"
        );
    }

    #[test]
    fn test_csv_escape() {
        assert_eq!(csv_escape("plain"), "plain");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_escape("line\nbreak"), "\"line\nbreak\"");
    }
}
