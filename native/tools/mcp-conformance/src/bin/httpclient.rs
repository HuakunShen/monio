use rmcp::{ServiceExt, model::CallToolRequestParams, transport::{StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig}};
#[tokio::main(flavor="current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let cfg = StreamableHttpClientTransportConfig::with_uri(a[1].clone()).auth_header(a[2].clone());
    let c = ().serve(StreamableHttpClientTransport::from_config(cfg)).await?;
    println!("tools: {:?}", c.list_tools(Default::default()).await?.tools.iter().map(|t| t.name.to_string()).collect::<Vec<_>>());
    let r = c.call_tool(CallToolRequestParams::new("monio_list_targets")).await?;
    println!("list_targets isError={:?} items={}", r.is_error, r.content.len());
    c.cancel().await?; Ok(())
}
