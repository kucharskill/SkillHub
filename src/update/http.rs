use std::{
    io::{self, Write},
    time::Instant,
};

pub fn get(url: &str, output: &mut dyn Write, limit: usize, deadline: Instant) -> io::Result<()> {
    // The updater owns a background thread. Keep network I/O off the gateway runtime.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(!cfg!(test) || url.starts_with("https:"))
            .user_agent(concat!("mcphub-launcher/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(io::Error::other)?;
        let mut response = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .timeout(super::remaining(deadline)?)
            .send()
            .await
            .map_err(io::Error::other)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(io::Error::other("update HTTP request failed"));
        }
        let mut left = limit;
        while let Some(bytes) = response.chunk().await.map_err(io::Error::other)? {
            super::remaining(deadline)?;
            left = left
                .checked_sub(bytes.len())
                .ok_or_else(|| io::Error::other("update response too large"))?;
            output.write_all(&bytes)?;
        }
        Ok(())
    })
}
