//! Print the device-card projection from the running backend's local IPC.
//!
//! ```text
//! cargo run -p oink-agent --example cards_probe
//! ```

fn main() -> anyhow::Result<()> {
    let data = oink_foundation::paths::data_dir();
    let client = oink_agent::ipc::Client::connect(&data)?;
    let cards = client.call(oink_agent::api::Request::DeviceCards)?;
    println!("{}", serde_json::to_string_pretty(&cards)?);
    Ok(())
}
