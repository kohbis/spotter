mod aws;
mod cli;
mod display;

use anyhow::Result;
use clap::Parser;
use cli::OutputFormat;
use reqwest::Client;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = cli::Cli::parse();

    env_logger::Builder::new()
        .filter_level(cli.verbose.log_level_filter())
        .init();

    cli::validate_cli(&cli)?;

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()?;

    // Fetch price data only when --spot-price is set; fetch both concurrently.
    let (advisor_data, price_data) = if cli.spot_price {
        let (advisor, price) = tokio::try_join!(
            aws::fetch_spot_advisor_data(&client),
            aws::fetch_spot_price_data(&client),
        )?;
        (advisor, Some(price))
    } else {
        (aws::fetch_spot_advisor_data(&client).await?, None)
    };

    // Validate the region against the fetched advisor data.
    cli::validate_region(
        &cli.region,
        advisor_data.spot_advisor.keys().map(String::as_str),
    )?;

    if let Some(price) = &price_data
        && !display::price_has_region(price, &cli.region)
    {
        log::warn!(
            "No spot price data for region '{}'; prices will be N/A",
            cli.region
        );
    }

    let mut rows = display::build_rows(
        &cli.region,
        &cli.instance_type,
        cli.os,
        &advisor_data,
        price_data.as_ref(),
    );
    display::sort_rows(&mut rows, cli.sort, cli.os);
    log::info!(
        "Found {} spot instances for region: {}, os: {}",
        rows.len(),
        cli.region,
        cli.os
    );

    if rows.is_empty() {
        log::warn!("No spot instances found for the given region, OS and filters");
    }

    let stdout = std::io::stdout().lock();
    let result = match cli.output {
        OutputFormat::Table => {
            display::write_table(&rows, &cli.region, cli.os, cli.spot_price, stdout)
        }
        OutputFormat::Json => {
            display::write_json(&rows, &cli.region, cli.os, cli.spot_price, stdout)
        }
        OutputFormat::Csv => display::write_csv(&rows, &cli.region, cli.os, cli.spot_price, stdout),
    };
    // A closed pipe (e.g. `| head`) is not an error for a CLI.
    if let Err(e) = result
        && !is_broken_pipe(&e)
    {
        return Err(e);
    }

    Ok(())
}

fn is_broken_pipe(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
            || cause
                .downcast_ref::<serde_json::Error>()
                .and_then(|e| e.io_error_kind())
                == Some(std::io::ErrorKind::BrokenPipe)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, ErrorKind, Write};

    struct BrokenPipeWriter;
    impl Write for BrokenPipeWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_is_broken_pipe() {
        let io_err = anyhow::Error::from(io::Error::from(ErrorKind::BrokenPipe));
        assert!(is_broken_pipe(&io_err));

        let json_err = serde_json::to_writer(BrokenPipeWriter, &[1, 2, 3]).unwrap_err();
        assert!(is_broken_pipe(&anyhow::Error::from(json_err)));

        let other = anyhow::Error::from(io::Error::from(ErrorKind::PermissionDenied));
        assert!(!is_broken_pipe(&other));
    }
}
