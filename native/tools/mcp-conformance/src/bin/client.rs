use rmcp::{ServiceExt, model::CallToolRequestParams};
use std::process::Stdio;
use tokio::process::Command;
#[tokio::main(flavor="current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let mut ch = Command::new(&a[1]).args(&a[2..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let (i, o) = (ch.stdin.take().unwrap(), ch.stdout.take().unwrap());
    let c = ().serve((o, i)).await?;
    println!("server: {:?}", c.peer_info().map(|i| (i.server_info.as_ref().map(|s| s.name.clone()), i.protocol_version.to_string())));
    let t = c.list_tools(Default::default()).await?;
    println!("tools: {:?}", t.tools.iter().map(|t| t.name.to_string()).collect::<Vec<_>>());
    let r = c.call_tool(CallToolRequestParams::new("monio_list_targets")).await?;
    println!("list_targets isError={:?} items={}", r.is_error, r.content.len());
    c.cancel().await?; let _ = ch.kill().await; Ok(())
}
