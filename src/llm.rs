//! OpenAI-compatible chat client for any vendor, plus key lookup.
//! Keys come from the environment (or a gitignored .env loaded into it), or the GNOME keyring (secret-tool).

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Coords {
    Pixels,
    Norm1000,
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub vendor: String,
    pub model: String,
    pub coords: Coords,
    /// OpenRouter only: pin the upstream provider (`openrouter:model+cerebras`), no fallback.
    pub route: Option<String>,
}

impl Spec {
    /// `vendor:model[+upstream][@pixels|@norm1000]`; Gemini defaults to its 0-1000 grid.
    pub fn parse(s: &str) -> Result<Self> {
        let (s, coords) = match s.rsplit_once('@') {
            Some((s, "pixels")) => (s, Some(Coords::Pixels)),
            Some((s, "norm1000")) => (s, Some(Coords::Norm1000)),
            _ => (s, None),
        };
        let (s, route) = match s.rsplit_once('+') {
            Some((s, r)) => (s, Some(r.to_string())),
            None => (s, None),
        };
        let (vendor, model) = s.split_once(':').context("model spec is vendor:model")?;
        anyhow::ensure!(route.is_none() || vendor == "openrouter", "+upstream works with openrouter: only");
        // Gemini models point on a 0-1000 grid, whoever serves them (Google or OpenRouter).
        let coords = coords.unwrap_or(if vendor == "gemini" || vendor == "jev" || model.contains("gemini") { Coords::Norm1000 } else { Coords::Pixels });
        base_url(vendor)?;
        Ok(Self { vendor: vendor.into(), model: model.into(), coords, route })
    }

    pub fn label(&self) -> String {
        match &self.route {
            Some(r) => format!("{}:{}+{r}", self.vendor, self.model),
            None => format!("{}:{}", self.vendor, self.model),
        }
    }
}

/// Models on your own machine (or server): no key needed unless the server wants one.
fn local(vendor: &str) -> bool {
    matches!(vendor, "ollama" | "lmstudio" | "local")
}

fn base_url(vendor: &str) -> Result<String> {
    let env = |var: &str, default: &str| std::env::var(var).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string());
    Ok(match vendor {
        "ollama" => return Ok(env("OLLAMA_BASE_URL", "http://127.0.0.1:11434/v1")),
        "lmstudio" => return Ok(env("LMSTUDIO_BASE_URL", "http://127.0.0.1:1234/v1")),
        // vLLM, llama.cpp's server or any other OpenAI-compatible server.
        "local" => return std::env::var("PARAGLIDE_BASE_URL").context("local: set PARAGLIDE_BASE_URL (for example http://127.0.0.1:8000/v1)"),
        "anthropic" => "https://api.anthropic.com/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "gemini" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "openrouter" => "https://openrouter.ai/api/v1",
        "cerebras" => "https://api.cerebras.ai/v1",
        "openai" => "https://api.openai.com/v1",
        // TypeSafe Jev through OpenRouter's Decisions API (same OpenRouter key).
        "jev" => "https://openrouter.ai/api/v1",
        _ => bail!("unknown vendor {vendor} (openrouter, groq, cerebras, gemini, openai, anthropic, ollama, lmstudio, local)"),
    }
    .to_string())
}

/// The key for a provider: the one saved in Settings, else the env var (GROQ_API_KEY ..., or .env), else
/// `secret-tool lookup service paraglide provider <vendor>`.
pub fn key(vendor: &str) -> Result<String> {
    if let Some((k, _)) = find_key(vendor) {
        return Ok(k);
    }
    if local(vendor) {
        return Ok("local".into());
    }
    let var = format!("{}_API_KEY", vendor.to_uppercase());
    bail!("no key for {vendor}: paste it in Settings (the gear), or add {var}=... to the .env file next to Paraglide")
}

/// The key and where it comes from: "saved" (Settings or the keyring) or "env".
pub fn find_key(vendor: &str) -> Option<(String, &'static str)> {
    let vendor = if vendor == "jev" { "openrouter" } else { vendor };
    if let Some((_, k)) = pasted().lock().unwrap().iter().find(|(v, _)| v == vendor) {
        return Some((k.clone(), "saved"));
    }
    let env = std::env::var(format!("{}_API_KEY", vendor.to_uppercase())).ok().filter(|k| !k.is_empty());
    let in_settings = crate::app::settings::key_saved(vendor);
    if local(vendor) && !in_settings {
        return env.map(|k| (k, "env"));
    }
    let found = pick_key(in_settings, env, || from_keyring(vendor));
    if let Some((k, "saved")) = &found {
        pasted().lock().unwrap().push((vendor.to_string(), k.clone())); // ask the keyring once
    }
    found
}

/// What they saved in Settings beats an older key in .env; a keyring entry made by hand comes last.
fn pick_key(in_settings: bool, env: Option<String>, keyring: impl Fn() -> Option<String>) -> Option<(String, &'static str)> {
    let saved = || keyring().map(|k| (k, "saved"));
    let env = env.map(|k| (k, if in_settings && cfg!(windows) { "saved" } else { "env" })); // Windows keeps it in the user environment
    if in_settings { saved().or(env) } else { env.or_else(saved) }
}

#[cfg(target_os = "linux")]
fn from_keyring(vendor: &str) -> Option<String> {
    let o = std::process::Command::new("secret-tool").args(["lookup", "service", "paraglide", "provider", vendor]).output().ok()?;
    let k = String::from_utf8(o.stdout).ok()?.trim().to_string();
    (o.status.success() && !k.is_empty()).then_some(k)
}

#[cfg(target_os = "macos")]
fn from_keyring(vendor: &str) -> Option<String> {
    let o = std::process::Command::new("security").args(["find-generic-password", "-s", "paraglide", "-a", vendor, "-w"]).output().ok()?;
    let k = String::from_utf8(o.stdout).ok()?.trim().to_string();
    (o.status.success() && !k.is_empty()).then_some(k)
}

#[cfg(windows)]
fn from_keyring(_: &str) -> Option<String> {
    None
}

/// Keys from the settings panel, and those already read from the keyring.
fn pasted() -> &'static std::sync::Mutex<Vec<(String, String)>> {
    static K: std::sync::OnceLock<std::sync::Mutex<Vec<(String, String)>>> = std::sync::OnceLock::new();
    K.get_or_init(Default::default)
}

/// Keep a key pasted into the settings panel: the system keyring on Linux (secret-tool), the user
/// environment on Windows (as setx does). It is used at once even when it can't be kept.
pub fn store_key(vendor: &str, key: &str) -> Result<()> {
    {
        let mut k = pasted().lock().unwrap();
        k.retain(|(v, _)| v != vendor);
        k.push((vendor.to_string(), key.to_string()));
    }
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        let mut c = std::process::Command::new("secret-tool")
            .args(["store", &format!("--label=Paraglide {vendor}"), "service", "paraglide", "provider", vendor])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .context("secret-tool (package libsecret-tools or libsecret) isn't installed")?;
        c.stdin.take().context("secret-tool stdin")?.write_all(key.as_bytes())?; // the key never goes on a command line
        anyhow::ensure!(c.wait()?.success(), "the system keyring did not take it (is it unlocked?)");
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        anyhow::ensure!(!key.contains(['"', '\\']), "it has a quote or a backslash in it");
        // `security -i` reads its commands from stdin, so the key never goes on a command line.
        let mut c = std::process::Command::new("security").arg("-i").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?;
        c.stdin.take().context("security stdin")?.write_all(format!("add-generic-password -U -s paraglide -a {vendor} -w \"{key}\"\n").as_bytes())?;
        c.wait()?;
        anyhow::ensure!(from_keyring(vendor).as_deref() == Some(key), "the Mac keychain did not take it (is it unlocked?)");
    }
    #[cfg(windows)]
    setx(vendor, key)?;
    Ok(())
}

/// Forget a key saved in Settings. One in .env or the environment is theirs to remove.
pub fn forget_key(vendor: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let ok = std::process::Command::new("secret-tool").args(["clear", "service", "paraglide", "provider", vendor]).status().context("secret-tool")?.success();
        anyhow::ensure!(ok || from_keyring(vendor).is_none(), "the system keyring did not remove it (is it unlocked?)");
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("security").args(["delete-generic-password", "-s", "paraglide", "-a", vendor]).output()?;
        anyhow::ensure!(from_keyring(vendor).is_none(), "the Mac keychain did not remove it (is it unlocked?)");
    }
    #[cfg(windows)]
    setx(vendor, "")?; // an empty one counts as none
    pasted().lock().unwrap().retain(|(v, _)| v != vendor);
    Ok(())
}

#[cfg(windows)]
fn setx(vendor: &str, key: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let var = format!("{}_API_KEY", vendor.to_uppercase());
    let ok = std::process::Command::new("setx").args([&var, key]).creation_flags(0x0800_0000).stdout(std::process::Stdio::null()).status()?.success();
    anyhow::ensure!(ok, "Windows did not save {var}");
    Ok(())
}

/// What a provider said about a key.
pub enum KeyCheck {
    Works(String),
    Refused(String),
    /// No answer (offline, their server is down): it says nothing about the key.
    Unknown(String),
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
}

pub struct Streamed {
    pub first_token: Duration,
    pub first_line: Duration,
    pub text: String,
}

pub struct Reply {
    pub text: String,
    pub latency: Duration,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

impl Client {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()?;
        Ok(Self { http })
    }

    fn body(spec: &Spec, system: &str, user: &str, jpeg: Option<&[u8]>, max_tokens: u32, stream: bool) -> Value {
        use base64::Engine;
        let mut content = vec![json!({"type": "text", "text": user})];
        if let Some(j) = jpeg {
            let b64 = base64::engine::general_purpose::STANDARD.encode(j);
            content.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b64}")}}));
        }
        let mut body = json!({
            "model": spec.model,
            "temperature": 0,
            "max_tokens": max_tokens,
            "stream": stream,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": content},
            ],
        });
        if let Some(r) = &spec.route {
            body["provider"] = json!({"order": [r], "allow_fallbacks": false});
        }
        // Speed over deliberation: switch thinking off where the vendor allows it.
        match spec.vendor.as_str() {
            // gpt-oss can't switch thinking off: "low" is its least.
            "groq" if spec.model.contains("gpt-oss") => body["reasoning_effort"] = json!("low"),
            "groq" => body["reasoning_effort"] = json!("none"),
            // Gemini 3.x on OpenRouter refuses "off"; ask for the least thinking it allows.
            "openrouter" if spec.model.contains("gemini") => body["reasoning"] = json!({"effort": "minimal"}),
            "openrouter" => body["reasoning"] = json!({"enabled": false}),
            _ => {}
        }
        body
    }

    /// POST with retries on 429/5xx. Returns the successful response and when its attempt started.
    async fn post(&self, vendor: &str, path: &str, req: impl Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Result<(reqwest::Response, Instant)> {
        let key = key(vendor)?;
        let mut attempt = 0;
        loop {
            let t = Instant::now();
            let resp = req(self.http.post(format!("{}/{path}", base_url(vendor)?)).bearer_auth(&key)).send().await?;
            let status = resp.status();
            if status.is_success() {
                return Ok((resp, t));
            }
            let wait = resp
                .headers()
                .get("retry-after")
                .and_then(|h| h.to_str().ok()?.parse::<f64>().ok())
                .unwrap_or(2f64.powi(attempt + 1));
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            if (status.as_u16() == 429 || status.is_server_error()) && attempt < 6 {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs_f64(wait.min(60.0))).await;
                continue;
            }
            bail!("{status}: {}", v["error"]["message"].as_str().or(v["error"].as_str()).unwrap_or("error"));
        }
    }

    /// One non-streaming chat call with an optional JPEG; only the successful attempt is timed.
    pub async fn chat(&self, spec: &Spec, system: &str, user: &str, jpeg: Option<&[u8]>) -> Result<Reply> {
        let body = Self::body(spec, system, user, jpeg, 256, false);
        let (resp, t) = self.post(&spec.vendor, "chat/completions", |r| r.json(&body)).await?;
        let v: Value = resp.json().await?;
        let latency = t.elapsed();
        Ok(Reply {
            text: v["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string(),
            latency,
            tokens_in: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            tokens_out: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        })
    }

    /// Streaming chat: time to first token and to the first complete line. With `lines`, each
    /// complete line is sent as soon as it arrives (the channel closes when the reply ends).
    pub async fn chat_stream(
        &self,
        spec: &Spec,
        system: &str,
        user: &str,
        jpeg: Option<&[u8]>,
        lines: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    ) -> Result<Streamed> {
        let body = Self::body(spec, system, user, jpeg, 700, true);
        let (mut resp, t) = self.post(&spec.vendor, "chat/completions", |r| r.json(&body)).await?;
        let (mut buf, mut text) = (String::new(), String::new());
        let (mut first_token, mut first_line, mut sent) = (None, None, 0);
        while let Some(chunk) = resp.chunk().await? {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(nl) = buf.find('\n') {
                let line: String = buf.drain(..=nl).collect();
                let Some(data) = line.trim().strip_prefix("data:") else { continue };
                let Ok(v) = serde_json::from_str::<Value>(data.trim()) else { continue };
                if let Some(d) = v["choices"][0]["delta"]["content"].as_str() {
                    if !d.is_empty() && first_token.is_none() {
                        first_token = Some(t.elapsed());
                    }
                    text.push_str(d);
                    if first_line.is_none() && text.trim_start().contains('\n') {
                        first_line = Some(t.elapsed());
                    }
                    while let Some(nl) = text[sent..].find('\n') {
                        if let Some(tx) = &lines {
                            let _ = tx.send(text[sent..sent + nl].to_string());
                        }
                        sent += nl + 1;
                    }
                }
            }
        }
        if let Some(tx) = &lines {
            if !text[sent..].trim().is_empty() {
                let _ = tx.send(text[sent..].to_string());
            }
        }
        let total = t.elapsed();
        Ok(Streamed { first_token: first_token.unwrap_or(total), first_line: first_line.unwrap_or(total), text })
    }

    /// Speech to text through an OpenAI-compatible /audio/transcriptions endpoint.
    pub async fn transcribe(&self, vendor: &str, model: &str, wav: Vec<u8>) -> Result<(String, Duration)> {
        let (resp, t) = self
            .post(vendor, "audio/transcriptions", |r| {
                let part = reqwest::multipart::Part::bytes(wav.clone()).file_name("audio.wav").mime_str("audio/wav").unwrap();
                r.multipart(
                    reqwest::multipart::Form::new()
                        .part("file", part)
                        .text("model", model.to_string())
                        .text("language", "en")
                        .text("temperature", "0")
                        .text("response_format", "json"),
                )
            })
            .await?;
        let v: Value = resp.json().await?;
        Ok((v["text"].as_str().unwrap_or_default().trim().to_string(), t.elapsed()))
    }

    /// Any Jev request (text state): returns the `answers` object and the latency.
    pub async fn jev(&self, model: &str, state: impl serde::Serialize, questions: Value) -> Result<(Value, Duration)> {
        let body = json!({"model": model, "state": state, "questions": questions});
        let (resp, t) = self.post("jev", "decisions", |r| r.json(&body)).await?;
        let v: Value = resp.json().await?;
        Ok((v["answers"].clone(), t.elapsed()))
    }

    /// Jev `box` question: where is the described target? Returns its centre as fractions
    /// of the image (x, y) and the box confidence.
    pub async fn jev_box(&self, model: &str, instruction: &str, jpeg: &[u8]) -> Result<((f64, f64), Option<f64>, Duration)> {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
        let body = json!({
            "model": model,
            "state": [
                "A computer screenshot. The user wants to click a user interface element.",
                {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b64}")}},
            ],
            "questions": {
                "target": {"type": "box", "instructions": format!("The element to click for: {instruction}")},
            },
        });
        let (resp, t) = self.post("jev", "decisions", |r| r.json(&body)).await?;
        let v: Value = resp.json().await?;
        let latency = t.elapsed();
        let b = &v["answers"]["target"]["box"];
        let f = |k: &str| b[k].as_f64().with_context(|| format!("no box.{k} in reply: {}", v["answers"]));
        let centre = ((f("left")? + f("right")?) / 2.0, (f("top")? + f("bottom")?) / 2.0);
        Ok((centre, v["answers"]["target"]["confidence"].as_f64(), latency))
    }

    /// Model ids the vendor lists (to pick candidates).
    /// OpenRouter's view of the key: (spent, limit) in dollars; limit None = no limit.
    pub async fn openrouter_credit(&self) -> Result<(f64, Option<f64>)> {
        let resp = self.http.get("https://openrouter.ai/api/v1/key").bearer_auth(key("openrouter")?).send().await?;
        anyhow::ensure!(resp.status().is_success(), "OpenRouter refused the key ({})", resp.status());
        let v: Value = resp.json().await?;
        Ok((v["data"]["usage"].as_f64().unwrap_or(0.0), v["data"]["limit"].as_f64()))
    }

    /// Does this provider take this key? Asked before it is saved; costs nothing.
    pub async fn check_key(&self, vendor: &str, key: &str) -> KeyCheck {
        let Ok(base) = base_url(vendor) else { return KeyCheck::Refused(format!("unknown provider {vendor}")) };
        // OpenRouter lists its models to anyone, so ask it about the key itself.
        let url = if vendor == "openrouter" { format!("{base}/key") } else { format!("{base}/models") };
        let req = self.http.get(url).timeout(Duration::from_secs(10));
        let req = if vendor == "anthropic" { req.header("x-api-key", key).header("anthropic-version", "2023-06-01") } else { req.bearer_auth(key) };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return KeyCheck::Unknown(if e.is_timeout() { "no answer in 10 s".into() } else { "no connection".into() }),
        };
        match resp.status().as_u16() {
            200..=299 if vendor == "openrouter" => {
                let d = resp.json::<Value>().await.unwrap_or_default();
                let used = d["data"]["usage"].as_f64().unwrap_or(0.0);
                KeyCheck::Works(match d["data"]["limit"].as_f64() {
                    Some(l) if used >= l => format!("over its spending limit (${used:.2} of ${l:.2}): raise it at openrouter.ai → Keys"),
                    Some(l) => format!("${used:.2} of ${l:.2} used"),
                    None => format!("${used:.2} used, no spending limit set"),
                })
            }
            200..=299 => KeyCheck::Works(String::new()),
            s @ (400 | 401 | 403) => KeyCheck::Refused(format!("the provider refused this key ({s})")),
            s => KeyCheck::Unknown(format!("it answered {s}")),
        }
    }

    pub async fn models(&self, vendor: &str) -> Result<Vec<String>> {
        let v: Value = self
            .http
            .get(format!("{}/models", base_url(vendor)?))
            .bearer_auth(key(vendor)?)
            .send()
            .await?
            .json()
            .await?;
        let mut ids: Vec<String> =
            v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
        ids.sort();
        Ok(ids)
    }
}

/// First two numbers after "click", else the first two numbers anywhere.
pub fn parse_point(text: &str) -> Option<(f64, f64)> {
    let lower = text.to_lowercase();
    let tail = lower.find("click").map_or(lower.as_str(), |i| &lower[i..]);
    let nums: Vec<f64> = tail
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|s| s.trim_matches('.').parse().ok())
        .take(2)
        .collect();
    (nums.len() == 2).then(|| (nums[0], nums[1]))
}

#[cfg(test)]
mod tests {
    /// In the real keychain, so only on CI's Mac.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_keeps_and_forgets() {
        if std::env::var("CI").is_err() {
            return;
        }
        super::store_key("groq", "made-up-key-1").unwrap();
        super::store_key("groq", "made-up-key-2").unwrap(); // replaces
        assert_eq!(super::from_keyring("groq").as_deref(), Some("made-up-key-2"));
        super::forget_key("groq").unwrap();
        assert_eq!(super::from_keyring("groq"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_key_saved_in_settings_beats_env() {
        let ring = || Some("new".to_string());
        assert_eq!(super::pick_key(true, Some("old".into()), ring), Some(("new".into(), "saved")));
        assert_eq!(super::pick_key(false, Some("old".into()), ring), Some(("old".into(), "env")));
        assert_eq!(super::pick_key(true, Some("old".into()), || None), Some(("old".into(), "env"))); // keyring gone: still works
        assert_eq!(super::pick_key(false, None, ring), Some(("new".into(), "saved")));
    }
}
