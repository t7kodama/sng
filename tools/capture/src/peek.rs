//! Prints what the server knows about every pane: for finding out why a state is wrong.
use sng::client::conn::Conn;
use sng::client::world::World;
use sng::proto::*;
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let mut c = Conn::open(&sng::paths::runtime())?;
    c.send(&ClientMsg::Attach)?;
    c.stream.set_read_timeout(Some(Duration::from_millis(400)))?;
    let mut w = World::default();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        match read_msg::<ServerMsg>(&mut c.stream) {
            Ok(Some(m)) => w.apply(&m),
            _ => break,
        }
    }
    for p in &w.state.panes {
        let text = w.screens.get(&p.id).map(|s| s.text()).unwrap_or_default();
        println!("=== {} {:?} {:?} tool={:?} subs={:?}\ntitle: {:?}\nverdict: {:?}", p.name, p.kind, p.status, p.tool, p.subagents, p.title, sng::server::detect::detect(&p.kind, &p.title, &text));
        for l in text.iter().filter(|l| !l.trim().is_empty()) {
            println!("| {l}");
        }
    }
    Ok(())
}
