use std::collections::HashMap;
use std::path::PathBuf;

use betake_cdp::protocol::accessibility::{AxNode, AxNodeId, GetFullAxTree};
use betake_cdp::protocol::page::{self, CaptureScreenshot, ImageFormat, Navigate};
use betake_cdp::{Browser, DIRECTORY_VARIABLE, Event, Executable};
use tokio::signal::unix::{SignalKind, signal};

fn print_tree(nodes: &HashMap<&AxNodeId, &AxNode>, id: &AxNodeId, depth: usize) {
    let Some(node) = nodes.get(id) else {
        return;
    };
    let shown = !node.ignored;
    if shown {
        let value = node
            .value()
            .map(|value| format!(" = {value:?}"))
            .unwrap_or_default();
        println!(
            "{:indent$}{} {:?}{value}",
            "",
            node.role().unwrap_or("?"),
            node.name().unwrap_or_default(),
            indent = depth * 2
        );
    }
    for child in &node.child_ids {
        print_tree(nodes, child, depth + usize::from(shown));
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let page_path = arguments.next().map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/lab.html"),
        PathBuf::from,
    );
    let hold = arguments.next().as_deref() == Some("--hold");
    let Some(executable) = Executable::from_environment()? else {
        println!("{DIRECTORY_VARIABLE} names no Chrome for Testing");
        return Ok(());
    };
    let browser = Browser::launch(&executable).await?;
    println!(
        "{} with process group {}",
        browser.version().product,
        browser.process_group()
    );
    let mut page = browser.open_page().await?;
    page.call(page::Enable {}).await?;
    page.call(Navigate {
        url: format!("file://{}", page_path.display()),
    })
    .await?;
    while !matches!(
        page.next_event().await?,
        Event::Page(page::Event::LoadEventFired(_))
    ) {}
    let tree = page.call(GetFullAxTree {}).await?;
    let nodes: HashMap<&AxNodeId, &AxNode> = tree
        .nodes
        .iter()
        .map(|node| (&node.node_id, node))
        .collect();
    if let Some(root) = tree.nodes.iter().find(|node| node.parent_id.is_none()) {
        print_tree(&nodes, &root.node_id, 0);
    }
    let screenshot = page
        .call(CaptureScreenshot {
            format: ImageFormat::Png,
            clip: None,
        })
        .await?;
    let size = screenshot
        .data
        .get(16..24)
        .and_then(|header| <[u8; 8]>::try_from(header).ok())
        .map(|header| {
            let [w0, w1, w2, w3, h0, h1, h2, h3] = header;
            (
                u32::from_be_bytes([w0, w1, w2, w3]),
                u32::from_be_bytes([h0, h1, h2, h3]),
            )
        });
    println!(
        "screenshot: {} bytes of PNG, {size:?} pixels",
        screenshot.data.len()
    );
    if hold {
        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        println!("holding the browser until SIGTERM or SIGINT");
        tokio::select! {
            _ = terminate.recv() => println!("SIGTERM: closing the browser"),
            _ = interrupt.recv() => println!("SIGINT: closing the browser"),
        }
    }
    drop(page);
    browser.close().await;
    Ok(())
}
