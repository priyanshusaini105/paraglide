//! How other programs on this computer reach the running Paraglide (`paraglide mcp` uses it): one
//! JSON line in, one out, on a loopback port. The port and a secret made at every start are in
//! `<state>/control.json`, readable only by you.

use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::bridge::{send_task, NOW, STOP};
use crate::agent::routines;
use crate::platform::{state_dir, Latest};

const MAX_LINE: u64 = 64 * 1024;

fn file() -> std::path::PathBuf {
    state_dir().join("control.json")
}

/// 32 random bytes as hex, from the system.
fn secret() -> Result<String> {
    let mut b = [0u8; 32];
    #[cfg(unix)]
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut b)?;
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            #[link_name = "SystemFunction036"]
            fn RtlGenRandom(buf: *mut u8, len: u32) -> u8;
        }
        anyhow::ensure!(unsafe { RtlGenRandom(b.as_mut_ptr(), 32) } != 0, "no random numbers");
    }
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (a, b)| x | (a ^ b)) == 0
}

/// Start listening (inside the agent's runtime).
pub fn serve(latest: Latest) -> Result<()> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    l.set_nonblocking(true)?;
    let (port, token) = (l.local_addr()?.port(), secret()?);
    std::fs::create_dir_all(state_dir())?;
    let _ = std::fs::remove_file(file());
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    std::io::Write::write_all(&mut opts.open(file())?, json!({"port": port, "token": token}).to_string().as_bytes())?;
    let l = TcpListener::from_std(l)?;
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let (token, latest) = (token.clone(), latest.clone());
            tokio::spawn(async move {
                let _ = one(s, &token, latest).await;
            });
        }
    });
    Ok(())
}

async fn one(s: TcpStream, token: &str, latest: Latest) -> Result<()> {
    let (r, mut w) = s.into_split();
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), BufReader::new(r.take(MAX_LINE)).read_line(&mut line)).await??;
    let m: Value = serde_json::from_str(&line)?;
    let reply = if same(m["token"].as_str().unwrap_or_default(), token) { answer(&m, latest).await } else { json!({"error": "wrong token"}) };
    w.write_all(format!("{reply}\n").as_bytes()).await?;
    Ok(())
}

async fn answer(m: &Value, latest: Latest) -> Value {
    match m["do"].as_str().unwrap_or_default() {
        "run" => {
            let text = m["text"].as_str().unwrap_or_default().trim().to_string();
            if text.is_empty() {
                return json!({"error": "say what to do"});
            }
            run(text).await
        }
        "run_routine" => {
            let name = m["name"].as_str().unwrap_or_default();
            match routines::load().into_iter().find(|r| r.name.eq_ignore_ascii_case(name.trim())) {
                Some(r) => run(r.phrase(&m["inputs"])).await,
                None => json!({"error": format!("no routine called {name:?}")}),
            }
        }
        "routines" => json!({"routines": routines::load()}),
        "status" => json!({"now": *NOW.lock().unwrap_or_else(|e| e.into_inner()), "live": super::settings::LIVE.load(Ordering::Relaxed)}),
        "stop" => {
            STOP.store(true, Ordering::Relaxed);
            json!({"stopped": true})
        }
        "screen" => screen(latest).await.unwrap_or_else(|e| json!({"error": format!("{e:#}")})),
        d => json!({"error": format!("unknown command {d:?}")}),
    }
}

async fn run(text: String) -> Value {
    match send_task(text) {
        Some(rx) => rx.await.unwrap_or_else(|_| json!({"error": "Paraglide closed before it finished"})),
        None => json!({"error": "Paraglide is still starting"}),
    }
}

async fn screen(latest: Latest) -> Result<Value> {
    use base64::Engine;
    let listing = crate::platform::elements::snapshot().await.map(|s| s.listing()).unwrap_or_default();
    let (jpeg, ..) = crate::agent::frame_jpeg(&latest)?;
    Ok(json!({"text": listing, "jpeg": base64::engine::general_purpose::STANDARD.encode(jpeg)}))
}

/// Ask the running Paraglide something, from another process.
pub async fn ask(mut m: Value) -> Result<Value> {
    let closed = "Paraglide isn't running. Open it first (paraglide ui)";
    let at: Value = serde_json::from_str(&std::fs::read_to_string(file()).context(closed)?)?;
    m["token"] = at["token"].clone();
    let port = at["port"].as_u64().context("control.json has no port")? as u16;
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.context(closed)?;
    s.write_all(format!("{m}\n").as_bytes()).await?;
    let mut out = String::new();
    BufReader::new(s).read_line(&mut out).await?;
    serde_json::from_str(&out).context("Paraglide closed before it finished")
}
