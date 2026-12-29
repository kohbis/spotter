use anyhow::{Result, bail};
use clap::Parser;
use clap_verbosity_flag::{InfoLevel, Verbosity};

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
pub struct Cli {
    /// AWS region (default: us-east-1)
    #[arg(short, long, default_value = "us-east-1")]
    pub region: String,

    /// EC2 instance type to filter by (family like 'm5', size like 'large', or full type like 'm5.large')
    #[arg(short, long)]
    pub instance_type: Option<String>,

    /// Show spot prices for Linux and Windows (for latest pricing information, check AWS Management Console)
    #[arg(long)]
    pub spot_price: bool,

    #[clap(flatten)]
    pub verbose: Verbosity<InfoLevel>,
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
        assert_eq!(cli.instance_type, None);
        assert!(!cli.spot_price);
    }

    #[test]
    fn test_cli_with_region() {
        let cli = Cli::parse_from(["spotter", "--region", "eu-west-1"]);
        assert_eq!(cli.region, "eu-west-1");
        assert_eq!(cli.instance_type, None);
        assert!(!cli.spot_price);

        // Test short form
        let cli = Cli::parse_from(["spotter", "-r", "ap-northeast-1"]);
        assert_eq!(cli.region, "ap-northeast-1");
    }

    #[test]
    fn test_cli_with_instance_type() {
        let cli = Cli::parse_from(["spotter", "--instance-type", "m5.large"]);
        assert_eq!(cli.region, "us-east-1");
        assert_eq!(cli.instance_type, Some("m5.large".to_string()));
        assert!(!cli.spot_price);

        // Test short form
        let cli = Cli::parse_from(["spotter", "-i", "t3"]);
        assert_eq!(cli.instance_type, Some("t3".to_string()));
    }

    #[test]
    fn test_cli_with_spot_price() {
        let cli = Cli::parse_from(["spotter", "--spot-price"]);
        assert_eq!(cli.region, "us-east-1");
        assert_eq!(cli.instance_type, None);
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
        ]);
        assert_eq!(cli.region, "us-west-2");
        assert_eq!(cli.instance_type, Some("c5.xlarge".to_string()));
        assert!(cli.spot_price);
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
