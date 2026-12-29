use anyhow::{Context, Result, anyhow};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;

pub const SPOT_ADVISOR_DATA_URL: &str =
    "https://spot-bid-advisor.s3.amazonaws.com/spot-advisor-data.json";
pub const SPOT_PRICE_DATA_URL: &str = "https://spot-price.s3.amazonaws.com/spot.js";

/// Typed representation of the Spot Advisor data.
/// Unknown fields are ignored so that minor schema changes do not break parsing.
#[derive(Debug, Deserialize)]
pub struct AdvisorData {
    #[serde(default)]
    pub instance_types: HashMap<String, InstanceType>,
    #[serde(default)]
    pub ranges: Option<Vec<InterruptionRange>>,
    /// Required: a missing key means the schema changed, which must surface as a parse error.
    pub spot_advisor: HashMap<String, HashMap<String, HashMap<String, AdvisorEntry>>>,
}

/// Per-instance-type specifications from the advisor data.
#[derive(Debug, Deserialize)]
pub struct InstanceType {
    #[serde(default)]
    pub cores: Option<u32>,
    #[serde(default)]
    pub ram_gb: Option<f64>,
}

/// An interruption-rate range from the advisor data (label looked up by `index`).
#[derive(Debug, Clone, Deserialize)]
pub struct InterruptionRange {
    pub index: u8,
    pub label: String,
}

/// Advisor entry for one instance type in one region/OS: interruption rate index and savings.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct AdvisorEntry {
    /// Interruption rate index (0..=4), looked up in `ranges`.
    #[serde(rename = "r")]
    pub rate_index: u8,
    /// Savings over on-demand, in percent.
    #[serde(rename = "s")]
    pub savings: u8,
}

/// Typed representation of the Spot Price data (extracted from the JSONP payload).
#[derive(Debug, Deserialize)]
pub struct PriceData {
    pub config: PriceConfig,
}

#[derive(Debug, Deserialize)]
pub struct PriceConfig {
    #[serde(default)]
    pub regions: Vec<PriceRegion>,
}

#[derive(Debug, Deserialize)]
pub struct PriceRegion {
    pub region: String,
    #[serde(rename = "instanceTypes", default)]
    pub instance_types: Vec<PriceInstanceType>,
}

/// A category of instance types; `size` on each entry already holds the full
/// instance type name (e.g. "m5.large"), so the category name itself is unused.
#[derive(Debug, Deserialize)]
pub struct PriceInstanceType {
    #[serde(default)]
    pub sizes: Vec<PriceSize>,
}

#[derive(Debug, Deserialize)]
pub struct PriceSize {
    pub size: String,
    #[serde(rename = "valueColumns", default)]
    pub value_columns: Vec<ValueColumn>,
}

#[derive(Debug, Deserialize)]
pub struct ValueColumn {
    pub name: String,
    #[serde(default)]
    pub prices: Option<Prices>,
}

#[derive(Debug, Deserialize)]
pub struct Prices {
    #[serde(rename = "USD")]
    pub usd: Option<String>,
}

/// Fetches and parses the Spot Advisor data.
pub async fn fetch_spot_advisor_data(client: &Client) -> Result<AdvisorData> {
    log::info!("Fetching spot advisor data...");
    let url = SPOT_ADVISOR_DATA_URL;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Failed to fetch spot advisor data from {url}"))?
        .error_for_status()
        .with_context(|| format!("Spot advisor data request returned an error for {url}"))?;
    let data = response
        .json::<AdvisorData>()
        .await
        .with_context(|| format!("Failed to parse spot advisor data from {url}"))?;
    log::debug!(
        "Fetched spot advisor data: {} regions",
        data.spot_advisor.len()
    );
    Ok(data)
}

/// Fetches and parses the Spot Price data (JSONP payload).
pub async fn fetch_spot_price_data(client: &Client) -> Result<PriceData> {
    log::info!("Fetching spot price data...");
    let url = SPOT_PRICE_DATA_URL;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("Failed to fetch spot price data from {url}"))?
        .error_for_status()
        .with_context(|| format!("Spot price data request returned an error for {url}"))?;
    let text = response
        .text()
        .await
        .with_context(|| format!("Failed to read spot price data from {url}"))?;
    let json_str = strip_jsonp(&text)
        .with_context(|| format!("Failed to extract JSON from spot price data at {url}"))?;
    let data = serde_json::from_str::<PriceData>(json_str)
        .with_context(|| format!("Failed to parse spot price data from {url}"))?;
    log::debug!(
        "Fetched spot price data: {} regions",
        data.config.regions.len()
    );
    Ok(data)
}

/// Extracts the JSON object from a JSONP payload such as `callback({...});`,
/// or from plain JSON. Returns the slice between the first '{' and the last '}',
/// or an error if either brace is missing. Never panics.
pub fn strip_jsonp(text: &str) -> Result<&str> {
    let start = text
        .find('{')
        .context("No JSON object found: missing opening '{'")?;
    let end = text
        .rfind('}')
        .context("No JSON object found: missing closing '}'")?;
    if end < start {
        return Err(anyhow!(
            "No JSON object found: closing '}}' appears before opening '{{'"
        ));
    }
    Ok(&text[start..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_advisor_data_requires_spot_advisor() {
        assert!(serde_json::from_value::<AdvisorData>(serde_json::json!({})).is_err());
        assert!(
            serde_json::from_value::<AdvisorData>(serde_json::json!({"spot_advisor": {}})).is_ok()
        );
    }

    #[test]
    fn test_strip_jsonp_callback() {
        let text = "callback({\"key\": \"value\"})";
        assert_eq!(strip_jsonp(text).unwrap(), "{\"key\": \"value\"}");
    }

    #[test]
    fn test_strip_jsonp_trailing_semicolon_and_newline() {
        let text = "callback({\"key\": \"value\"});\n";
        assert_eq!(strip_jsonp(text).unwrap(), "{\"key\": \"value\"}");
    }

    #[test]
    fn test_strip_jsonp_plain_json() {
        let text = "{\"key\": \"value\"}";
        assert_eq!(strip_jsonp(text).unwrap(), "{\"key\": \"value\"}");
    }

    #[test]
    fn test_strip_jsonp_nested_braces() {
        let text = "callback({\"outer\": {\"inner\": 1}});";
        assert_eq!(strip_jsonp(text).unwrap(), "{\"outer\": {\"inner\": 1}}");
    }

    #[test]
    fn test_strip_jsonp_missing_opening_brace() {
        assert!(strip_jsonp("callback(\"key\": 1);").is_err());
    }

    #[test]
    fn test_strip_jsonp_missing_closing_brace() {
        assert!(strip_jsonp("callback({\"key\": 1;").is_err());
    }

    #[test]
    fn test_strip_jsonp_no_braces() {
        assert!(strip_jsonp("callback();").is_err());
        assert!(strip_jsonp("").is_err());
    }

    #[test]
    fn test_strip_jsonp_parses_as_valid_json() {
        let text = "callback({\"key\": \"value\"});\n";
        let json_str = strip_jsonp(text).unwrap();
        let value: serde_json::Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(value, serde_json::json!({"key": "value"}));
    }
}
