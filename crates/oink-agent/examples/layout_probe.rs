//! Print the applied layout from the running backend's local IPC.
//!
//! ```text
//! cargo run -p oink-agent --example layout_probe
//! ```

fn main() -> anyhow::Result<()> {
    let data = oink_foundation::paths::data_dir();
    let client = oink_agent::ipc::Client::connect(&data)?;
    let layout = client.call(oink_agent::api::Request::Layout)?;
    println!("{}", serde_json::to_string_pretty(&layout)?);
    Ok(())
}
