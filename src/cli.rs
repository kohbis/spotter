use anyhow::{Result, bail, ensure};
use clap::{Parser, ValueEnum};
use clap_verbosity_flag::{InfoLevel, Verbosity};
use std::fmt;

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
pub struct Cli {
    /// AWS region (default: us-east-1)
    #[arg(short, long, default_value = "us-east-1")]
    pub region: String,

    /// EC2 instance types to filter by (family like 'm5', size like 'large', or full type like 'm5.large'); accepts comma-separated values and/or repeated flags
    #[arg(short, long, value_delimiter = ',')]
    pub instance_type: Vec<String>,

    /// Operating system whose advisor data supplies interruption rate and savings
    #[arg(long, value_enum, default_value_t = Os::Linux)]
    pub os: Os,

    /// Show spot prices for Linux and Windows (for latest pricing information, check AWS Management Console)
    #[arg(long)]
    pub spot_price: bool,

    /// Sort rows by the given key ('price' requires --spot-price)
    #[arg(long, value_enum, default_value_t = SortKey::Name)]
    pub sort: SortKey,

    /// Output format (logs always go to stderr, so json/csv stdout stays machine-readable)
    #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
    pub output: OutputFormat,

    #[clap(flatten)]
    pub verbose: Verbosity<InfoLevel>,
}

/// Operating system selecting which advisor OS map supplies the data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum Os {
    #[default]
    Linux,
    Windows,
}

impl Os {
    /// Key of this OS in the advisor data map.
    pub fn advisor_key(self) -> &'static str {
        match self {
            Os::Linux => "Linux",
            Os::Windows => "Windows",
        }
    }

    /// Lowercase label used in logs and machine-readable output.
    pub fn as_str(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
        }
    }
}

impl fmt::Display for Os {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sort key for the output rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum SortKey {
    /// Family, then cores, then memory, then name (default)
    #[default]
    Name,
    /// Savings descending, ties fall back to name order
    Savings,
    /// Interruption index ascending, then savings descending, ties fall back to name order
    Interruption,
    /// Spot price for the selected OS ascending, unparsable/missing prices last
    Price,
}

impl fmt::Display for SortKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SortKey::Name => "name",
            SortKey::Savings => "savings",
            SortKey::Interruption => "interruption",
            SortKey::Price => "price",
        })
    }
}

/// Output format for the rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Table,
    Json,
    Csv,
}

impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            OutputFormat::Table => "table",
            OutputFormat::Json => "json",
            OutputFormat::Csv => "csv",
        })
    }
}

/// Validates flag combinations that must hold before any network fetch.
pub fn validate_cli(cli: &Cli) -> Result<()> {
    ensure!(
        !(cli.sort == SortKey::Price && !cli.spot_price),
        "--sort price requires --spot-price (no price data is fetched otherwise)"
    );
    Ok(())
}

/// Validates that the provided region exists in the given list of available
/// regions (taken from the fetched Spot Advisor data).
/// On failure, returns an error listing the available regions, sorted.
pub fn validate_region<'a>(
    region: &str,
    available_regions: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let mut regions: Vec<&str> = available_regions.into_iter().collect();
    if regions.contains(&region) {
        Ok(())
    } else {
        regions.sort_unstable();
        bail!(
            "Invalid AWS region '{}'. Available regions: {}",
            region,
            regions.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn test_cli_default_values() {
        let cli = Cli::parse_from(["spotter"]);
        assert_eq!(cli.region, "us-east-1");
        assert!(cli.instance_type.is_empty());
        assert!(!cli.spot_price);
        assert_eq!(cli.os, Os::Linux);
        assert_eq!(cli.sort, SortKey::Name);
        assert_eq!(cli.output, OutputFormat::Table);
    }

    #[test]
    fn test_cli_with_region() {
        let cli = Cli::parse_from(["spotter", "--region", "eu-west-1"]);
        assert_eq!(cli.region, "eu-west-1");
        assert!(cli.instance_type.is_empty());
        assert!(!cli.spot_price);

        // Test short form
        let cli = Cli::parse_from(["spotter", "-r", "ap-northeast-1"]);
        assert_eq!(cli.region, "ap-northeast-1");
    }

    #[test]
    fn test_cli_with_instance_type() {
        let cli = Cli::parse_from(["spotter", "--instance-type", "m5.large"]);
        assert_eq!(cli.region, "us-east-1");
        assert_eq!(cli.instance_type, vec!["m5.large".to_string()]);
        assert!(!cli.spot_price);

        // Test short form
        let cli = Cli::parse_from(["spotter", "-i", "t3"]);
        assert_eq!(cli.instance_type, vec!["t3".to_string()]);
    }

    #[test]
    fn test_cli_with_multiple_instance_types() {
        // Comma-separated values
        let cli = Cli::parse_from(["spotter", "-i", "m5,c5"]);
        assert_eq!(cli.instance_type, vec!["m5".to_string(), "c5".to_string()]);

        // Repeated flags
        let cli = Cli::parse_from(["spotter", "-i", "m5", "-i", "large"]);
        assert_eq!(
            cli.instance_type,
            vec!["m5".to_string(), "large".to_string()]
        );

        // Comma-separated and repeated combined
        let cli = Cli::parse_from(["spotter", "-i", "m5,c5", "-i", "large"]);
        assert_eq!(
            cli.instance_type,
            vec!["m5".to_string(), "c5".to_string(), "large".to_string()]
        );
    }

    #[test]
    fn test_cli_with_os() {
        let cli = Cli::parse_from(["spotter", "--os", "windows"]);
        assert_eq!(cli.os, Os::Windows);

        let cli = Cli::parse_from(["spotter", "--os", "linux"]);
        assert_eq!(cli.os, Os::Linux);

        // Invalid value is rejected
        assert!(Cli::try_parse_from(["spotter", "--os", "macos"]).is_err());
    }

    #[test]
    fn test_cli_with_sort() {
        let cli = Cli::parse_from(["spotter", "--sort", "savings"]);
        assert_eq!(cli.sort, SortKey::Savings);

        let cli = Cli::parse_from(["spotter", "--sort", "interruption"]);
        assert_eq!(cli.sort, SortKey::Interruption);

        let cli = Cli::parse_from(["spotter", "--sort", "price"]);
        assert_eq!(cli.sort, SortKey::Price);

        assert!(Cli::try_parse_from(["spotter", "--sort", "bogus"]).is_err());
    }

    #[test]
    fn test_cli_with_output() {
        let cli = Cli::parse_from(["spotter", "--output", "json"]);
        assert_eq!(cli.output, OutputFormat::Json);

        let cli = Cli::parse_from(["spotter", "--output", "csv"]);
        assert_eq!(cli.output, OutputFormat::Csv);

        assert!(Cli::try_parse_from(["spotter", "--output", "yaml"]).is_err());
    }

    #[test]
    fn test_cli_with_spot_price() {
        let cli = Cli::parse_from(["spotter", "--spot-price"]);
        assert_eq!(cli.region, "us-east-1");
        assert!(cli.instance_type.is_empty());
        assert!(cli.spot_price);
    }

    #[test]
    fn test_cli_with_multiple_args() {
        let cli = Cli::parse_from([
            "spotter",
            "--region",
            "us-west-2",
            "--instance-type",
            "c5.xlarge",
            "--spot-price",
            "--os",
            "windows",
            "--sort",
            "price",
            "--output",
            "json",
        ]);
        assert_eq!(cli.region, "us-west-2");
        assert_eq!(cli.instance_type, vec!["c5.xlarge".to_string()]);
        assert!(cli.spot_price);
        assert_eq!(cli.os, Os::Windows);
        assert_eq!(cli.sort, SortKey::Price);
        assert_eq!(cli.output, OutputFormat::Json);
    }

    #[test]
    fn test_validate_cli_sort_price_requires_spot_price() {
        let cli = Cli::parse_from(["spotter", "--sort", "price"]);
        let result = validate_cli(&cli);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("--sort price requires --spot-price")
        );

        let cli = Cli::parse_from(["spotter", "--sort", "price", "--spot-price"]);
        assert!(validate_cli(&cli).is_ok());

        let cli = Cli::parse_from(["spotter", "--sort", "savings"]);
        assert!(validate_cli(&cli).is_ok());

        let cli = Cli::parse_from(["spotter"]);
        assert!(validate_cli(&cli).is_ok());
    }

    #[test]
    fn test_os_keys_and_labels() {
        assert_eq!(Os::Linux.advisor_key(), "Linux");
        assert_eq!(Os::Windows.advisor_key(), "Windows");
        assert_eq!(Os::Linux.as_str(), "linux");
        assert_eq!(Os::Windows.as_str(), "windows");
        assert_eq!(Os::Windows.to_string(), "windows");
    }

    #[test]
    fn test_cli_help() {
        let mut cmd = Cli::command();
        cmd.build();

        // This test just verifies that the help command can be built without errors
        // We're not checking the actual help text content
    }

    #[test]
    fn test_validate_region_valid() {
        let regions = ["us-east-1", "eu-west-1", "ap-northeast-1"];
        assert!(validate_region("us-east-1", regions).is_ok());
        assert!(validate_region("eu-west-1", regions).is_ok());
        assert!(validate_region("ap-northeast-1", regions).is_ok());
    }

    #[test]
    fn test_validate_region_new_regions() {
        // Regions missing from the old hardcoded list but present in the real data
        let regions = ["ap-east-2", "ap-southeast-5", "mx-central-1"];
        assert!(validate_region("ap-east-2", regions).is_ok());
        assert!(validate_region("ap-southeast-5", regions).is_ok());
        assert!(validate_region("mx-central-1", regions).is_ok());
    }

    #[test]
    fn test_validate_region_invalid_lists_available_regions_sorted() {
        let regions = ["us-east-1", "ap-east-2", "eu-west-1"];
        let result = validate_region("invalid-region", regions);
        assert!(result.is_err());

        let error_message = result.unwrap_err().to_string();
        assert!(error_message.contains("Invalid AWS region 'invalid-region'"));
        // Available regions must be listed, sorted
        assert!(error_message.contains("ap-east-2, eu-west-1, us-east-1"));

        assert!(validate_region("us-east-3", regions).is_err());
        assert!(validate_region("", regions).is_err());
    }
}
