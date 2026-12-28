//! The agent, `paraglide run`: say something (or type it), and the computer does it.
//! The mic is always listening: Silero VAD finds the end of each request (300 ms of silence) ->
//! local Whisper -> fast-path rules, else the screenshot agent -> risk check -> portal input.
//! Move the mouse to take over (a screen corner always stops it). Everything is logged locally (see `Log`).

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

pub mod commands;
pub mod instant;
pub mod memory;
pub mod prompts;
pub mod routines;
pub mod understand;
pub mod verify;

use self::commands::*;
use self::instant::*;
use self::memory::{reward_for, Episode, Memory};
use self::prompts::*;
use self::understand::Understood;
use crate::app::bridge::*;
use crate::llm::{Client, Coords, Spec};
use crate::platform::elements::{self, Pressed, Screen};
use crate::platform::{state_dir, Desktop};
use crate::voice::stt::{wav_bytes, Local};
use crate::voice::*;

const MAX_TURNS: usize = 40;
const MAX_COMMANDS: usize = 12; // per turn: a whole form at once
const MAX_TIME: Duration = Duration::from_secs(600);
/// Takes over once when the usual planner is stuck: 100% of clicks right in bench/RESULTS.md, but slower.
const STRONGER: &str = "openrouter:anthropic/claude-haiku-5.5";
/// Reads the element list: the cheapest that does the tasks in bench/tasks.
const PLANNER: &str = "openrouter:deepseek/deepseek-v4.1-flash-1214";
/// Takes over for a turn that needs the picture: clicking by position takes better eyes.
const SEER: &str = STRONGER;
/// How long a step by name waits for its element to show up.
const APPEAR: Duration = Duration::from_millis(2500);
const MAX_EDGE: u32 = 1280;

/// A point the planner gave, in the desktop's own coordinates, kept on screen.
fn screen_point(d: &Desktop, coords: Coords, size: (u32, u32), (x, y): (f64, f64)) -> (f64, f64) {
    let (lw, lh) = (d.logical.0 as f64, d.logical.1 as f64);
    let (px, py) = match coords {
        Coords::Pixels => (x * lw / size.0 as f64, y * lh / size.1 as f64),
        Coords::Norm1000 => (x / 1000.0 * lw, y / 1000.0 * lh),
    };
    (px.clamp(0.0, lw - 1.0), py.clamp(0.0, lh - 1.0))
}

/// In the window, Paraglide's own pointer glides to the spot it is about to click (about 0.2 s,
/// easing out), so you can follow what it does.
// ponytail: single monitor; desktop coordinates are taken as the window system's.
async fn glide_to(x: f64, y: f64, label: &str, click: bool) {
    static AT: std::sync::Mutex<Option<(f64, f64)>> = std::sync::Mutex::new(None);
    if UI.get().is_none() {
        return;
    }
    let from = AT.lock().unwrap().replace((x, y)).unwrap_or((x - 60.0, y - 90.0));
    const FRAMES: u32 = 13;
    for i in 1..=FRAMES {
        let t = 1.0 - (1.0 - i as f64 / FRAMES as f64).powi(3);
        ui_send(json!({"event": "__cursor", "x": from.0 + (x - from.0) * t, "y": from.1 + (y - from.1) * t, "label": label, "click": click && i == FRAMES}));
        tokio::time::sleep(std::time::Duration::from_millis(16)).await;
    }
}

/// Everything that happens, for tracking and improving Paraglide: one folder per session under
/// ~/.local/state/paraglide/logs/<unix time>/ with events.jsonl plus each request's audio (NNN.wav)
/// and screenshots (NNN-turnT.jpg). It holds what you said and what was on screen, so it stays on
/// this machine and never goes in git.
struct Log {
    dir: PathBuf,
    file: File,
}

impl Log {
    fn new() -> Result<Self> {
        let dir = state_dir().join("logs").join((unix_ms() / 1000).to_string());
        std::fs::create_dir_all(&dir)?;
        let file = File::options().create(true).append(true).open(dir.join("events.jsonl"))?;
        Ok(Self { dir, file })
    }

    fn event(&self, req: u32, event: &str, mut data: Value) {
        data["t_ms"] = json!(unix_ms());
        data["req"] = json!(req);
        data["event"] = json!(event);
        let _ = (&self.file).write_all(format!("{data}\n").as_bytes());
        ui_send(data);
    }

    /// Save a file next to events.jsonl and return its name for the event.
    fn save(&self, name: String, bytes: &[u8]) -> String {
        if let Err(e) = std::fs::write(self.dir.join(&name), bytes) {
            eprintln!("log: {name}: {e}");
        }
        name
    }
}

/// Newest frame, downscaled to a long edge of 1280 px, as JPEG. Returns (jpeg, width, height).
fn screenshot(d: &Desktop) -> Result<(Vec<u8>, u32, u32)> {
    frame_jpeg(&d.latest)
}

pub(crate) fn frame_jpeg(latest: &crate::platform::Latest) -> Result<(Vec<u8>, u32, u32)> {
    let (w, h, rgba) = {
        let latest = latest.lock().unwrap();
        let f = latest.as_ref().context("no screen frame yet")?;
        (f.width, f.height, f.to_rgba())
    };
    let img = image::RgbaImage::from_raw(w, h, rgba).context("frame size")?;
    let s = (MAX_EDGE as f64 / w.max(h) as f64).min(1.0);
    let (sw, sh) = ((w as f64 * s).round() as u32, (h as f64 * s).round() as u32);
    let small = image::DynamicImage::ImageRgba8(img).resize_exact(sw, sh, image::imageops::FilterType::Triangle).to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80).encode_image(&small)?;
    Ok((jpeg, sw, sh))
}

struct Ctx<'a> {
    d: &'a Desktop,
    live: bool,
    events: &'a mut UnboundedReceiver<Event>,
    stt: &'a Local,
    log: &'a Log,
    req: u32,
    browser: String,
    /// Events that arrived while a request was running; they are handled next, in order.
    pending: VecDeque<Event>,
    /// The utterance whose finished clauses are running now: its own partials don't interrupt.
    utt: u64,
    /// What was learned in earlier sessions, and this request's steps and model turns so far.
    memory: Memory,
    steps: Vec<String>,
    turns: u32,
    session: String,
    /// The request being handled (for the messaging check), and the one before (context for understanding).
    request: String,
    /// The last few requests and what came of them, oldest first: what "it", "there" and
    /// "book on Chrome" refer to.
    recent: VecDeque<String>,
    /// The last scroll (wheel steps, down positive) and when, for "again" / "a little more".
    last_scroll: Option<(i32, Instant)>,
    /// Showing them how (guide mode): only pointing and explaining, never acting.
    guide: bool,
    /// A background check of the last "done": (episode id, request, Jev's answer).
    check: Option<(u64, String, tokio::task::JoinHandle<Result<(bool, Duration)>>)>,
    /// Speech heard while a request runs, already being understood, oldest first.
    ahead: Vec<Ahead>,
    /// Typed lines taken in while something ran (their ids), and whether one changed the running request.
    typed: u64,
    changed: bool,
    /// `find_front` had its one go.
    nudged: bool,
    /// The tip about reading pages by name was given.
    tipped: bool,
    /// The running request came from another program (MCP).
    remote: bool,
    /// The last request the screen agent finished and its steps: what "save this" saves.
    last_done: Option<(String, Vec<String>)>,
    /// You ticked "don't ask again this session": risky steps run without asking until restart.
    allow_all: bool,
}

/// An utterance heard while a request ran, understood right away so it is ready when its turn comes.
struct Ahead {
    id: u64,
    task: Option<tokio::task::JoinHandle<Result<Understood>>>,
    understood: Option<Understood>,
    /// Its "stop" or correction already ended a request.
    acted: bool,
}

/// Words that make Enter or a Send button deliver a message to someone.
const MESSAGING: &[&str] = &["chat", "message", "send", "reply", "email", "mail", "dm", "text", "tweet", "post", "comment", "tell", "ping"];

/// In a request to message someone, Enter or clicking Send sends it: ask first.
fn sends_message(request: &str, cmd: &Cmd) -> bool {
    let req = crate::agent::memory::words(request);
    // "Text" as in Text Editor or a text field isn't a message.
    let thing = |i: usize| req[i] == "text" && req.get(i + 1).is_some_and(|n| ["editor", "file", "files", "field", "box", "document"].contains(&n.as_str()));
    let about = (0..req.len()).any(|i| MESSAGING.contains(&req[i].as_str()) && !thing(i));
    let sends = match cmd {
        Cmd::Press(k) => k.to_lowercase().contains("enter"),
        Cmd::Type(t) | Cmd::Fill { text: t, .. } => t.contains('\n'), // a line break is an Enter
        Cmd::Click { label, .. } | Cmd::Tap { name: label, .. } => label.to_lowercase().contains("send"),
        _ => false,
    };
    about && sends
}

impl Ctx<'_> {
    /// Apply the background done-check if it has finished (or wait for it when `wait`).
    async fn apply_check(&mut self, wait: bool) {
        let Some((_, _, h)) = &self.check else { return };
        if !wait && !h.is_finished() {
            return;
        }
        let (id, request, h) = self.check.take().unwrap();
        let verdict = match tokio::time::timeout(Duration::from_secs(5), h).await {
            Ok(Ok(Ok(v))) => v,
            _ => return,
        };
        self.log.event(self.req, "done_check", json!({"for": request, "done": verdict.0, "ms": ms(verdict.1)}));
        if !verdict.0 {
            println!("  check: the screen may not show {request:?} done (not counted as a success)");
            self.memory.rescore(id, 0.0, "jev: screen does not show it done");
        }
    }

    /// Whisper, then drop what it invents from noise. Returns (kept text, raw text, time).
    fn hear(&self, audio: &[f32]) -> Result<(String, String, Duration)> {
        let (raw, dt) = self.stt.transcribe(audio)?;
        // Whisper's own noise markers ("[BLANK_AUDIO]", "(wind)") have no words; the model judges the rest.
        let noise = !raw.chars().any(char::is_alphanumeric) || (raw.trim().starts_with(['[', '(']) && raw.trim().ends_with([']', ')']));
        Ok((if noise { String::new() } else { raw.clone() }, raw, dt))
    }

    fn context(&self) -> Option<String> {
        (!self.recent.is_empty()).then(|| self.recent.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n"))
    }

    /// Speech or typing while a request runs waits its turn. New speech is transcribed and
    /// understood at once, so it is ready when its turn comes (and `stop_asked` can see a "stop").
    fn intake(&mut self, client: &Client, event: Event) {
        match event {
            Event::Spoken { id, audio, ended } if id != self.utt => match self.hear(&audio) {
                Ok((text, raw, stt)) if !text.is_empty() => {
                    self.heard_meanwhile(id, text, raw, audio, ended, stt, client);
                }
                Ok((_, raw, _)) => self.log.event(self.req, "ignored_noise", json!({"raw": raw})),
                Err(_) => {}
            },
            Event::Typed(t) if t.trim().is_empty() => {}
            Event::Typed(t) if matches!(t.trim().to_lowercase().trim_end_matches(['.', '!']), "stop" | "cancel") => STOP.store(true, Ordering::Relaxed),
            // Typed while it works counts like speech: it can stop or change what is running.
            Event::Typed(text) => {
                self.typed += 1;
                self.heard_meanwhile((1 << 40) + self.typed, text.clone(), text, Vec::new(), Instant::now(), Duration::ZERO, client);
            }
            other => self.pending.push_back(other),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn heard_meanwhile(&mut self, id: u64, text: String, raw: String, audio: Vec<f32>, ended: Instant, stt: Duration, client: &Client) {
        let running = format!("- \"{}\": still running", self.request);
        let prev = Some(self.context().map_or(running.clone(), |c| format!("{c}\n{running}")));
        let (c, t, b) = (client.clone(), text.clone(), self.browser.clone());
        let task = Some(tokio::spawn(crate::agent::understand::understand(c, t, b, prev)));
        self.ahead.push(Ahead { id, task, understood: None, acted: false });
        self.pending.push_back(Event::Heard { id, text, raw, audio, ended, stt });
    }

    /// What interrupted the running task, when it changes the task rather than ending it: it is
    /// taken out of the queue and becomes part of the request.
    fn take_change(&mut self) -> Option<String> {
        let a = self.ahead.iter().position(|a| a.acted && a.understood.as_ref().is_some_and(|u| u.instead && !u.stop))?;
        let id = self.ahead.remove(a).id;
        let p = self.pending.iter().position(|e| matches!(e, Event::Heard { id: i, .. } if *i == id))?;
        let Some(Event::Heard { text, .. }) = self.pending.remove(p) else { return None };
        println!("  changed on the way: {text:?}");
        self.log.event(self.req, "changed", json!({"text": text}));
        self.request = format!("{} -- then they said: {text}", self.request);
        self.changed = true;
        Some(text)
    }

    /// Did something said since this request started ask to stop it, or correct it? Then whatever
    /// was said before that is dropped too: the stop or correction comes next.
    async fn stop_asked(&mut self) -> bool {
        if STOP.swap(false, Ordering::Relaxed) {
            // Stop means all of it: what other programs have waiting goes too.
            for e in std::mem::take(&mut self.pending) {
                match e {
                    Event::Task { reply, .. } => drop(reply.send(json!({"how": "interrupted", "summary": "Stopped before it started."}))),
                    e => self.pending.push_back(e),
                }
            }
            return true;
        }
        let mut by = None;
        for a in &mut self.ahead {
            if let Some(h) = a.task.as_mut().filter(|h| h.is_finished()) {
                a.understood = h.await.ok().and_then(Result::ok);
                a.task = None;
            }
            if !a.acted && a.understood.as_ref().is_some_and(|u| u.stop || u.instead) {
                a.acted = true;
                by = Some(a.id);
                break;
            }
        }
        let Some(by) = by else { return false };
        let before: Vec<u64> = self.ahead.iter().take_while(|a| a.id != by).map(|a| a.id).collect();
        self.ahead.retain(|a| !before.contains(&a.id));
        self.pending.retain(|e| !matches!(e, Event::Heard { id, .. } if before.contains(id)));
        true
    }

    /// Sleep, still taking in speech; true when it asks to stop what is running.
    async fn pause(&mut self, client: &Client, wait: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < wait {
            tokio::time::sleep(Duration::from_millis(50).min(wait.saturating_sub(t.elapsed()))).await;
            while let Ok(ev) = self.events.try_recv() {
                self.intake(client, ev);
            }
            if self.stop_asked().await {
                return true;
            }
        }
        false
    }

    /// Let the screen react: until frames stop coming for `still`, at least `min` and at most `max`.
    /// Some: it was stopped meanwhile, and why.
    async fn settle(&mut self, client: &Client, min: Duration, still: Duration, max: Duration) -> Option<&'static str> {
        let (t, mut frames, mut since) = (Instant::now(), *self.d.frames.lock().unwrap(), Instant::now());
        while t.elapsed() < max {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if self.taken_over() {
                println!("  STOPPED: you took over (moved the mouse, a screen corner, or Esc twice)");
                return Some("kill_switch");
            }
            while let Ok(ev) = self.events.try_recv() {
                self.intake(client, ev);
            }
            if self.stop_asked().await {
                return Some("interrupted");
            }
            let f = *self.d.frames.lock().unwrap();
            if f != frames {
                (frames, since) = (f, Instant::now());
            } else if t.elapsed() >= min && since.elapsed() >= still {
                break;
            }
        }
        None
    }

    /// Wait for a yes: typed y/yes, or spoken yes/yeah/do it/go ahead.
    async fn confirm(&mut self) -> bool {
        println!("    Do it? Say \"yes\" or type y. Anything else skips.");
        let event = loop {
            tokio::select! {
                e = self.events.recv() => match e {
                    // Another program's request is never the answer: only you can allow a step.
                    Some(e @ Event::Task { .. }) => self.pending.push_back(e),
                    e => break e,
                },
                _ = tokio::time::sleep(Duration::from_millis(100)) => if STOP.load(Ordering::Relaxed) {
                    return false; // the loop that runs the steps sees STOP next
                },
            }
        };
        let answer = match event {
            Some(Event::Typed(t)) => t,
            Some(Event::Spoken { audio, .. }) => self.hear(&audio).map(|h| h.0).unwrap_or_default(),
            Some(Event::Heard { text, .. }) => text,
            Some(Event::Partial { .. }) => return self.confirm_again().await,
            Some(Event::Task { .. }) | None => String::new(),
        };
        let a = answer.to_lowercase();
        let a = a.trim().trim_end_matches(['.', '!']);
        if a == "always" {
            println!("    allowed, and won't ask again this session");
            self.allow_all = true;
            self.log.event(self.req, "allow_all", json!({}));
            return true;
        }
        let ok = ["y", "yes", "yeah", "yep", "do it", "confirm", "go ahead"]
            .iter()
            .any(|w| a == *w || a.starts_with(&format!("{w} ")) || a.starts_with(&format!("{w},")));
        println!("    {answer:?} -> {}", if ok { "yes" } else { "skipped" });
        ok
    }

    /// A partial transcript is not an answer: keep waiting for the whole one.
    fn confirm_again(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + '_>> {
        Box::pin(self.confirm())
    }

    /// Risk check, then run one command (or print it in dry-run), and log it.
    /// `size` is the screenshot the coordinates refer to.
    /// Live, with the app window up: minimize it so screenshots, clicks and keys reach the desktop.
    /// You took over: a screen corner always stops it; moving the mouse yourself (or Esc twice on
    /// Windows) stops a live run.
    fn taken_over(&self) -> bool {
        self.d.in_corner() || (self.live && self.d.user_took_over())
    }

    /// No window has announced itself since the start: let go of the focus and take it back (the
    /// overview, open and closed), so the one in front does. Once.
    async fn find_front(&mut self) {
        if !self.live || self.nudged || WINDOW_UP.load(Ordering::Relaxed) || !elements::front_unknown() {
            return;
        }
        self.nudged = true;
        for _ in 0..2 {
            if let Some(k) = keysyms("super") {
                let _ = self.d.press(&k).await;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    async fn make_room(&self) {
        if self.live && WINDOW_UP.swap(false, Ordering::Relaxed) {
            ui_send(json!({"event": "__hide"}));
            tokio::time::sleep(Duration::from_millis(300)).await;
            // The window behind it gets the focus and says so.
            let t = Instant::now();
            while elements::following() && elements::front().is_none() && t.elapsed() < Duration::from_millis(600) {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
    }

    async fn act(&mut self, line: &str, cmd: &Cmd, flagged: bool, coords: Coords, size: (u32, u32), t0: Instant) -> Result<bool> {
        if self.guide && !matches!(cmd, Cmd::Point { .. } | Cmd::Done(_)) {
            println!("    guide mode: shows, never acts: skipped {cmd:?}");
            return Ok(false);
        }
        let risky = is_risky(cmd, flagged) || sends_message(&self.request, cmd);
        let mut confirmed = Value::Null;
        if risky {
            println!("  ! risky: {cmd:?}{}", if flagged { " (flagged by the model)" } else { "" });
            // Shortcuts you chose are for your own requests: another program's always wait for you.
            if self.live && self.allow_all && !self.remote {
                println!("    allowed: you said don't ask again this session");
                confirmed = json!(true);
            } else if self.live {
                let wait = if self.remote { 0 } else { crate::app::settings::countdown() };
                let window = elements::snapshot().await.map(|s| s.window).unwrap_or_default();
                self.log.event(self.req, "ask", json!({"line": line, "cmd": format!("{cmd:?}"), "countdown_s": wait,
                    "window": window, "request": self.request, "remote": self.remote}));
                // With a countdown set (Settings), the step goes ahead unless you skip it in time.
                let ok = match wait {
                    0 => self.confirm().await,
                    n => tokio::time::timeout(Duration::from_secs(n), self.confirm()).await.unwrap_or_else(|_| {
                        println!("    allowed: nobody cancelled within {n} s");
                        true
                    }),
                };
                confirmed = json!(ok);
                // The bar took clicks while it asked. It must let go before the step clicks, or it gets that click.
                ui_send(json!({"event": "answered"}));
                tokio::time::sleep(Duration::from_millis(80)).await;
                self.d.arm(); // the mouse moved to answer, not to take over
            } else {
                println!("    dry-run: would ask before doing it");
            }
        }
        if self.live {
            self.make_room().await; // after an Allow/Skip, the window is back up
        }
        let result = if confirmed == json!(false) {
            Ok(false)
        } else if self.live {
            self.execute(cmd, coords, size).await.map(|_| true)
        } else {
            println!("    dry-run: {cmd:?}");
            Ok(true)
        };
        self.log.event(
            self.req,
            "action",
            json!({"line": line, "cmd": format!("{cmd:?}"), "risky": risky, "model_flagged": flagged, "confirmed": confirmed,
                   "live": self.live, "at_ms": t0.elapsed().as_millis() as u64,
                   "error": result.as_ref().err().map(|e| format!("{e:#}"))}),
        );
        result
    }

    /// Start an app, or bring it to the front when it is running: GNOME leaves a running app's window
    /// behind the one in use ("... is ready"), so switch to it the way a person does, by its name in the overview.
    async fn open_app(&self, id: &str, what: &str) -> Result<()> {
        let target = Target::App(id.to_string());
        if !elements::following() || elements::overview().await.is_none() {
            return launch(&target);
        }
        let name = instant::apps().iter().find(|(i, _)| i == id).map_or(what, |(_, n)| n);
        let before = elements::front();
        let old = elements::snapshot().await.unwrap_or_default();
        if before.as_ref().is_some_and(|(_, app)| is_app(app, id, name)) {
            return launch(&target);
        }
        if !is_running(id, name).await {
            launch(&target)?;
            if new_front(&before, Duration::from_secs(4)).await {
                elements::changed_from(&old, Duration::from_millis(1200)).await;
                return Ok(());
            }
        }
        self.switch_to(name).await?;
        elements::changed_from(&old, Duration::from_millis(1200)).await;
        Ok(())
    }

    /// Open a web page, and bring the browser forward when it was running behind another window.
    async fn open_url(&self, url: &Target) -> Result<()> {
        launch(url)?;
        let Some((id, name)) = default_browser() else { return Ok(()) };
        if !elements::following() || elements::overview().await.is_none() {
            return Ok(());
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1500) {
            if elements::front().is_some_and(|(_, app)| is_app(&app, &id, &name)) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        // Not running yet: it comes to the front by itself once it has started.
        if is_running(&id, &name).await { self.switch_to(&name).await } else { Ok(()) }
    }

    /// Switch to a running app by its name in GNOME's overview.
    async fn switch_to(&self, name: &str) -> Result<()> {
        if elements::overview().await != Some(true) {
            self.d.press(&keysyms("super").context("super")?).await?;
        }
        // Never type the name into anything but the overview.
        let t = Instant::now();
        while elements::overview().await != Some(true) {
            if t.elapsed() > Duration::from_secs(1) {
                bail!("{name} is open but could not be brought to the front");
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.d.type_text(name).await?;
        tokio::time::sleep(Duration::from_millis(600)).await; // the search results
        self.d.press(&keysyms("enter").context("enter")?).await?;
        if !new_front(&None, Duration::from_secs(3)).await {
            let _ = self.d.press(&keysyms("escape").context("escape")?).await;
            bail!("{name} did not come to the front");
        }
        Ok(())
    }

    async fn execute(&self, cmd: &Cmd, coords: Coords, size: (u32, u32)) -> Result<()> {
        let d = self.d;
        match cmd {
            Cmd::Click { x, y, label, how } => {
                let (px, py) = screen_point(d, coords, size, (*x, *y));
                glide_to(px, py, label, true).await;
                d.click(px, py, *how).await?;
                tokio::time::sleep(Duration::from_millis(120)).await; // the focus moves before anything is typed
            }
            Cmd::Drag { from, to } => {
                let (from, to) = (screen_point(d, coords, size, *from), screen_point(d, coords, size, *to));
                glide_to(from.0, from.1, "Drag", true).await;
                d.drag(from, to).await?;
            }
            Cmd::Wait(ms) => tokio::time::sleep(Duration::from_millis(*ms)).await,
            Cmd::Point { x, y, label } => {
                let (px, py) = screen_point(d, coords, size, (*x, *y));
                ui_send(json!({"event": "__ink", "x": px, "y": py, "text": label}));
            }
            Cmd::Tap { role, name, nth } => {
                let e = elements::find(role, name, *nth, APPEAR).await?;
                if let Pressed::FocusedNeedsEnter = elements::press(&e).await? {
                    d.press(&keysyms("enter").context("enter")?).await?;
                }
            }
            Cmd::Fill { role, name, nth, text } => {
                let e = elements::find(role, name, *nth, APPEAR).await?;
                if !elements::fill(&e, text).await? {
                    for _ in 0..2 {
                        tokio::time::sleep(Duration::from_millis(60)).await; // the focus lands
                        d.press(&keysyms("ctrl+a").context("ctrl+a")?).await?;
                        match text.is_empty() {
                            true => d.press(&keysyms("backspace").context("backspace")?).await?,
                            false => d.type_text(text).await?,
                        }
                        if elements::arrived(&e, text).await {
                            return Ok(());
                        }
                    }
                    bail!("the field \"{name}\" doesn't hold the text after typing it");
                }
            }
            Cmd::TapN(n) | Cmd::FillN(n, _) => bail!("there is no element {n}"),
            Cmd::Type(t) => {
                d.type_text(t).await?;
                // Keys land after the call: the next click must not take the focus from them.
                tokio::time::sleep(Duration::from_millis(120 + 3 * t.chars().count().min(200) as u64)).await;
            }
            Cmd::Press(k) => d.press(&keysyms(k).with_context(|| format!("unknown key {k}"))?).await?,
            Cmd::Scroll(n) => d.scroll(*n).await?,
            Cmd::Open(what) => {
                match open_target(what).with_context(|| format!("no app or website called {what:?}"))? {
                    Target::App(id) => self.open_app(&id, what).await?,
                    url => self.open_url(&url).await?,
                }
            }
            Cmd::Search(q) => self.open_url(&Target::Url(google_url(q))).await?,
            Cmd::Done(_) | Cmd::Look(_) | Cmd::Show(_) | Cmd::Note(_) | Cmd::Plan(_) | Cmd::See => {}
        }
        Ok(())
    }
}

/// Does the running app `app` belong to this desktop file? GNOME Web is "web" in the menu and
/// "epiphany" when it runs, so its id (org.gnome.Epiphany) counts too.
fn is_app(app: &str, id: &str, name: &str) -> bool {
    elements::same_app(app, name) || elements::same_app(app, id.rsplit('.').next().unwrap_or(id))
}

async fn is_running(id: &str, name: &str) -> bool {
    elements::running(name).await || elements::running(id.rsplit('.').next().unwrap_or(id)).await
}

/// Wait until another window than `before` is in front.
async fn new_front(before: &Option<(String, String)>, max: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < max {
        let now = elements::front();
        if now.is_some() && now != *before {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    false
}

fn ms(d: Duration) -> String {
    format!("{} ms", d.as_millis())
}

/// Enough named elements to work without a picture.
fn by_name(s: &Screen) -> bool {
    !hides_its_pages(s) && (s.rich() || s.items.len() >= 5)
}

/// A Chromium browser started without accessibility: its buttons show, its page doesn't.
fn hides_its_pages(s: &Screen) -> bool {
    cfg!(target_os = "linux") && !s.page && ["Brave", "Google Chrome", "Chromium", "Microsoft Edge", "Vivaldi"].iter().any(|b| s.window.ends_with(b))
}

/// Did this step press, type or fill something, so that the screen has changed since the model saw it?
fn pressed(step: &str) -> bool {
    ["tap", "fill", "type", "click", "double", "rightclick", "drag"].contains(&step.split_whitespace().next().unwrap_or_default())
}

/// The screen agent: look, act, repeat. It reads the window's elements by name and takes a picture
/// only when that isn't enough. `history` is what was already done for this request.
/// Returns how it ended (for the log) and the model's summary if any.
async fn agent(cx: &mut Ctx<'_>, client: &Client, spec: &Spec, said: &str, mut history: Vec<String>, t0: Instant) -> Result<(&'static str, String)> {
    let mut main = spec.clone();
    let (mut want_picture, mut stuck) = (false, false);
    let mut plan = String::new();
    let change = |t: String| format!("THE USER INTERRUPTED: \"{t}\". From here on do what they want now; undo what no longer fits.");
    // Every (screen, steps) so far: the same steps on the same screen go nowhere, however long the loop is.
    let mut tried: Vec<(String, Vec<String>)> = Vec::new();
    let mut last_turn: Vec<String> = Vec::new();
    let turns = if cx.live { MAX_TURNS } else { 1 };
    for turn in 1..=turns {
        if t0.elapsed() > MAX_TIME {
            println!("  stopped: {} s limit", MAX_TIME.as_secs());
            return Ok(("time_limit", String::new()));
        }
        let (jpeg, w, h) = screenshot(cx.d)?;
        let screen = if cx.guide { Screen::default() } else { elements::snapshot().await.unwrap_or_default() };
        let listed = !screen.items.is_empty();
        let picture = cx.guide || want_picture || !by_name(&screen);
        want_picture = false;
        if picture && !cx.guide && !cx.tipped && hides_its_pages(&screen) {
            cx.tipped = true;
            println!("  tip: {} doesn't let Paraglide read its pages, so it works from pictures (slower). See: paraglide doctor", screen.window);
            cx.log.event(cx.req, "tip", json!({"window": screen.window}));
        }
        let at = history.len();
        let shot = cx.log.save(format!("{:03}-turn{turn}.jpg", cx.req), &jpeg);
        let done_so_far = if history.is_empty() { String::new() } else { format!("\nAlready done:\n{}", history.join("\n")) };
        cx.turns = turn as u32;
        let (earlier, again) = earlier_for(&cx.recent, if cx.request.is_empty() { said } else { &cx.request });
        let words = if cx.request.is_empty() || cx.request == said { String::new() } else { format!("\n(understood as: {said})") };
        let user = format!("Request: {}{words}{again}{earlier}{done_so_far}{}", if words.is_empty() { said } else { &cx.request }, cx.memory.hints(said)) + &if listed { format!("\n\n{}", screen.listing_after(&history)) } else { String::new() };
        let user = if plan.is_empty() { user } else { format!("{user}\n\nYour plan: {plan}") };
        let spec = if picture && main.label() == PLANNER { Spec::parse(SEER)? } else { main.clone() };
        let (tx, mut rx) = unbounded_channel();
        let t_turn = Instant::now();
        let system = if cx.guide { guide_prompt(spec.coords, w, h) } else { system_prompt(spec.coords, w, h, &cx.browser, listed, picture) };
        let stream = client.chat_stream(&spec, &system, &user, picture.then_some(&jpeg[..]), Some(tx));
        let exec = async {
            let (mut n, mut summary, mut stopped, mut interrupted, mut this_turn, mut see) = (0, None, false, false, Vec::<String>::new(), false);
            enum Next {
                Line(String),
                Event(Event),
                Tick,
                End,
            }
            let mut open: Option<String> = None;
            loop {
                let next = tokio::select! {
                    l = rx.recv() => l.map_or(Next::End, Next::Line),
                    Some(ev) = cx.events.recv() => Next::Event(ev),
                    _ = tokio::time::sleep(Duration::from_millis(100)) => Next::Tick,
                };
                let line = match next {
                    // Cut off inside a quote: use what came, once.
                    Next::End => match open.take() {
                        Some(l) => l,
                        None => break,
                    },
                    Next::Event(ev) => {
                        cx.intake(client, ev);
                        continue;
                    }
                    Next::Tick => {
                        if cx.stop_asked().await {
                            interrupted = true;
                            break;
                        }
                        continue;
                    }
                    Next::Line(l) => match whole_line(&mut open, l.trim()) {
                        Some(l) => l,
                        None => continue,
                    },
                };
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                let Some((cmd, flagged)) = parse_line(&line) else {
                    println!("  ? not a command: {line}");
                    continue;
                };
                let (cmd, line) = match resolve(cmd, &screen) {
                    Ok(c @ (Cmd::Tap { .. } | Cmd::Fill { .. })) => {
                        let l = stored(&c, flagged);
                        (c, l)
                    }
                    Ok(c) => (c, line),
                    Err(e) => {
                        println!("  ? {line}: {e}");
                        history.push(format!("FAILED {line}: {e}"));
                        n += 1;
                        continue;
                    }
                };
                match &cmd {
                    Cmd::See => {
                        see = true;
                        break;
                    }
                    Cmd::Note(t) => {
                        println!("  note: {t}");
                        cx.log.event(cx.req, "note", json!({"text": t}));
                        history.push(line.clone());
                        this_turn.push(line);
                        n += 1; // it may be all this turn does; twice the same is going in circles
                        continue;
                    }
                    Cmd::Plan(t) => {
                        println!("  plan: {t}");
                        cx.log.event(cx.req, "plan", json!({"text": t}));
                        plan = t.clone();
                        continue;
                    }
                    _ => {}
                }
                if let Cmd::Done(s) = &cmd {
                    // Said before seeing what its presses did ("Next" pressed, two pages to go): look first.
                    if cx.live && this_turn.iter().any(|s| pressed(s)) {
                        println!("  checking the screen before calling it done");
                        break;
                    }
                    println!("  done: {s}   (+{} since you finished)", ms(t0.elapsed()));
                    summary = Some(s.clone());
                    break;
                }
                if n == MAX_COMMANDS {
                    println!("  stopped: {MAX_COMMANDS} commands per turn");
                    break;
                }
                if cx.taken_over() {
                    stopped = true;
                    break;
                }
                println!("  turn {turn} -> {line}   (+{})", ms(t0.elapsed()));
                this_turn.push(line.clone());
                match cx.act(&line, &cmd, flagged, spec.coords, (w, h), t0).await {
                    Ok(true) => {
                        cx.steps.push(line.clone());
                        history.push(line);
                    }
                    Ok(false) if cx.live => {
                        history.push(format!("THE USER SAID NO to: {line}. Don't do it another way; do the rest without it, or finish with done"));
                        n += 1;
                        break;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        println!("    failed: {e:#}");
                        history.push(format!("FAILED {line}: {e:#}"));
                        n += 1;
                        break; // the rest of the reply counted on it
                    }
                }
                n += 1;
            }
            (n, summary, stopped, interrupted, this_turn, see)
        };
        let (streamed, (n, summary, stopped, interrupted, this_turn, see)) = tokio::join!(stream, exec);
        let s = streamed?;
        println!("  turn {turn}: planner first line {} · reply {}", ms(s.first_line), ms(t_turn.elapsed()));
        cx.log.event(
            cx.req,
            "turn",
            json!({"turn": turn, "planner": spec.label(), "screenshot": shot, "size": [w, h], "elements": screen.items.len(), "picture": picture, "prompt": user, "reply": s.text,
                   "first_token_ms": s.first_token.as_millis() as u64, "first_line_ms": s.first_line.as_millis() as u64,
                   "reply_ms": t_turn.elapsed().as_millis() as u64}),
        );
        if stopped {
            println!("  STOPPED: you took over (moved the mouse, a screen corner, or Esc twice)");
            return Ok(("kill_switch", String::new()));
        }
        if interrupted {
            if let Some(t) = cx.take_change() {
                history.push(change(t));
                tried.clear();
                last_turn.clear();
                continue;
            }
            println!("  stopped: you said stop or corrected it");
            return Ok(("interrupted", String::new()));
        }
        if let Some(s) = summary {
            return Ok(("done", s));
        }
        if !cx.live {
            return Ok(("dry_run", String::new()));
        }
        // What each screen said, so facts from a page left behind aren't lost when the model takes no notes.
        let saw = screen.gist();
        if !saw.is_empty() && !history.contains(&saw) {
            history.insert(at, saw);
        }
        if see && !picture {
            want_picture = true;
            continue;
        }
        let no_coords = |v: &Vec<String>| v.iter().map(|s| crate::agent::memory::strip_coords(s)).collect::<Vec<_>>();
        let state = (screen.listing(), no_coords(&this_turn));
        let again = n > 0 && (no_coords(&this_turn) == no_coords(&last_turn) || (listed && tried.iter().filter(|t| **t == state).count() >= 2));
        tried.push(state);
        if n == 0 || again {
            if stuck {
                println!("  stopped: {}", if again { "the same steps again, they are not working" } else { "it had nothing more to try" });
                return Ok((if again { "repeating" } else { "no_commands" }, String::new()));
            }
            // Once: a better model, with the picture, told that this didn't work.
            stuck = true;
            want_picture = true;
            tried.clear();
            if main.vendor == "openrouter" {
                main = Spec::parse(STRONGER)?;
            }
            println!("  stuck: trying once more with {}", main.label());
            cx.log.event(cx.req, "stuck", json!({"turn": turn, "planner": main.label()}));
            history.push("FAILED: you are going in circles; these steps were already done and did not help. Do something you have not tried".into());
        }
        let press = this_turn.iter().any(|s| pressed(s));
        last_turn = this_turn;
        if let Some(why) = cx.settle(client, Duration::from_millis(if picture { 400 } else { 150 }), Duration::from_millis(if picture { 300 } else { 180 }), Duration::from_secs(3)).await {
            if let Some(t) = cx.take_change() {
                history.push(change(t));
                tried.clear();
                last_turn.clear();
                continue;
            }
            return Ok((why, String::new()));
        }
        if listed && press {
            elements::changed_from(&screen, Duration::from_millis(1200)).await;
        }
    }
    println!("  stopped: {turns} turns without done");
    Ok(("turn_limit", String::new()))
}

/// The last 4 requests before `req` in a session log, as `Ctx::context` writes them.
fn ends_before(events: &[Value], req: u64) -> Vec<String> {
    let ends: Vec<String> = events
        .iter()
        .filter(|e| e["event"] == "end" && e["req"].as_u64().is_some_and(|r| r < req))
        .map(|e| {
            let s = e["summary"].as_str().unwrap_or_default();
            let steps: Vec<&str> = e["steps"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let outcome = if s.is_empty() { steps.join("; ") } else { s.to_string() };
            format!("- \"{}\": {}{}", e["request"].as_str().unwrap_or_default(), e["how"].as_str().unwrap_or_default(), if outcome.is_empty() { String::new() } else { format!(" ({outcome})") })
        })
        .collect();
    ends[ends.len().saturating_sub(4)..].to_vec()
}

/// `agent-replay SESSION REQ [--planner vendor:model]`: ask the screen agent again for a logged
/// request's first turn, on its saved screenshot, with today's prompt. For checking prompt fixes.
pub async fn agent_replay(args: &[String]) -> Result<()> {
    let [session, req, ..] = args else { bail!("usage: agent-replay SESSION REQ [--planner vendor:model]") };
    let req: u64 = req.parse()?;
    let planner = args.iter().position(|a| a == "--planner").and_then(|i| args.get(i + 1)).map_or(SEER, String::as_str);
    let dir = state_dir().join("logs").join(session);
    let events: Vec<Value> = std::fs::read_to_string(dir.join("events.jsonl"))?.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let at = |ev: &str| events.iter().find(|e| e["req"] == req && e["event"] == ev);
    let goal = at("understood")
        .and_then(|e| e["reply"].as_str())
        .and_then(|r| crate::agent::understand::parse(r).cmds.into_iter().find_map(|(c, _)| if let Cmd::Look(g) = c { Some(g) } else { None }));
    // --understand: ask the understanding model again (today's prompt) instead of using the logged goal.
    let goal = if args.iter().any(|a| a == "--understand") {
        let heard = at("heard").and_then(|e| e["text"].as_str()).unwrap_or_default().to_string();
        let ctx = (!ends_before(&events, req).is_empty()).then(|| ends_before(&events, req).join("\n"));
        let u = crate::agent::understand::understand(Client::new()?, heard, default_browser().map_or("unknown".into(), |(_, n)| n), ctx).await?;
        println!("understood: {}", u.raw.replace('\n', " / "));
        u.cmds.into_iter().find_map(|(c, _)| if let Cmd::Look(g) = c { Some(g) } else { None })
    } else {
        goal
    };
    let said = goal.or_else(|| at("heard").and_then(|e| e["text"].as_str()).map(str::to_string)).context("no such request in that session")?;
    let earlier = ends_before(&events, req).join("\n");
    let earlier = if earlier.is_empty() { earlier } else { format!("\nTheir earlier requests (oldest first), for what this one leaves out:\n{earlier}") };
    let jpeg = std::fs::read(dir.join(format!("{req:03}-turn1.jpg"))).context("no screenshot for that request (only screen-agent requests have one)")?;
    let img = image::load_from_memory(&jpeg)?;
    let spec = Spec::parse(planner)?;
    let browser = default_browser().map_or("unknown".into(), |(_, name)| name);
    let heard = at("heard").and_then(|e| e["text"].as_str()).unwrap_or_default();
    let words = if heard.is_empty() || heard == said { String::new() } else { format!("\nTheir own words: \"{heard}\"") };
    // --show "question": guide mode on this screenshot instead.
    let show = args.iter().position(|a| a == "--show").and_then(|i| args.get(i + 1));
    let user = match show {
        Some(q) => format!("Request: {q}"),
        None => format!("Request: {said}{words}{earlier}"),
    };
    println!("{user}\n---");
    let system = if show.is_some() { guide_prompt(spec.coords, img.width(), img.height()) } else { system_prompt(spec.coords, img.width(), img.height(), &browser, false, true) };
    let reply = Client::new()?.chat(&spec, &system, &user, Some(&jpeg)).await?;
    println!("{}\n({} ms)", reply.text.trim(), reply.latency.as_millis());
    Ok(())
}

pub async fn run(args: &[String]) -> Result<()> {
    if let Err(e) = elements::watch().await {
        println!("can't follow which window is in front, so the agent works from pictures: {e:#}");
    }
    let _ = crate::app::bridge::WATCHING.set(());
    let mut live = false;
    let mut planner = PLANNER.to_string();
    let mut whisper = "small".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--live" => live = true,
            "--planner" => {
                planner = args.get(i + 1).context("--planner vendor:model")?.clone();
                i += 1;
            }
            "--whisper" => {
                whisper = args.get(i + 1).context("--whisper base|small")?.clone();
                i += 1;
            }
            a => bail!("unknown argument {a}; usage: run [--live] [--planner vendor:model] [--whisper base|small]"),
        }
        i += 1;
    }
    let spec = Spec::parse(&planner)?;

    whisper_rs::install_logging_hooks(); // keep whisper.cpp's logs out of the terminal
    anyhow::ensure!(Path::new(&format!("models/ggml-{whisper}.bin")).exists(), "missing models/ggml-{whisper}.bin (see README)");
    let (mut stt, t) = Local::load(&whisper)?;
    // Names Whisper otherwise mishears ("DeepSeq", "deep-sick"), and a warm-up so the first request isn't slow.
    stt.prompt = Some("Open Chrome. Search for the latest DeepSeek model. Go to GitHub dot com. Open Brave. Scroll down. Press enter.".into());
    stt.transcribe(&vec![0.0; RATE])?;
    println!("speech-to-text: local whisper {whisper} ({}), loaded in {}", if stt.on_gpu { "GPU" } else { "CPU" }, ms(t));
    if cfg!(feature = "gpu") && !stt.on_gpu {
        println!("the graphics memory is nearly full, so speech runs on the CPU (slower); close some apps and restart to use the GPU");
    }
    let d = Desktop::start().await?;
    d.wait_frame(Duration::from_secs(5)).await?;
    let client = Client::new()?;
    let t = Instant::now();
    if let Err(e) = client.chat(&spec, "Reply with OK.", "ping", None).await {
        println!("planner warm-up failed: {e:#}");
    }
    println!("planner: {} ({:?} coordinates), connection warmed in {}", spec.label(), spec.coords, ms(t.elapsed()));
    let log = Log::new()?;
    println!("log: {}", log.dir.display());
    log.event(
        0,
        "session",
        json!({"planner": spec.label(), "understand": crate::agent::understand::MODEL, "coords": format!("{:?}", spec.coords), "whisper": whisper, "gpu": stt.on_gpu,
               "live": live, "screen": [d.logical.0, d.logical.1], "end_silence_ms": END_SILENCE_MS, "version": env!("CARGO_PKG_VERSION")}),
    );
    crate::app::settings::LIVE.store(live, Ordering::Relaxed);
    crate::app::settings::init();
    ui_send(crate::app::settings::snapshot());
    ui_send(routines::event(&routines::load()));

    let (tx, mut events) = unbounded_channel();
    let _ = TYPED.set(tx.clone());
    if let Err(e) = crate::app::control::serve(d.latest.clone()) {
        println!("other programs (MCP) can't reach this session: {e:#}");
    }
    let listener = Listener::start(tx.clone())?;
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(Event::Typed(line)).is_err() {
                break;
            }
        }
    });
    // Mic check: a Bluetooth headset sends zeros for ~1.5 s while it wakes, so allow 3 s.
    #[cfg(not(target_os = "linux"))]
    let mic = "default microphone".to_string();
    #[cfg(target_os = "linux")]
    let mic = Command::new("pactl").arg("get-default-source").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let t = Instant::now();
    while !listener.hears_signal() && t.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mic_ok = listener.hears_signal();
    if mic_ok {
        println!("mic: ok ({mic})");
    } else {
        println!("mic: SILENT ({mic}). Check the input device in Settings > Sound, or that the mic isn't muted. Typing still works.");
    }
    log.event(0, "mic", json!({"source": mic, "signal": mic_ok}));
    match *d.cursor.lock().unwrap() {
        Some((x, y)) => println!("kill switch armed: pointer seen at {x},{y}"),
        None => println!("kill switch: pointer not seen yet (it shows up once the mouse moves)"),
    }
    println!(
        "{}. To stop it, move the mouse (or into a screen corner).",
        if live { "LIVE: commands really run" } else { "DRY-RUN: nothing is clicked (add --live to act)" }
    );

    let browser = default_browser().map_or("unknown".into(), |(_, name)| name);
    println!("default browser: {browser}");
    let memory = Memory::load()?;
    let wins = memory.episodes.iter().filter(|e| e.reward > 0.0).count();
    println!("memory: {} past requests ({wins} worked) in {}", memory.episodes.len(), crate::agent::memory::path().display());
    let session = log.dir.file_name().map_or(String::new(), |n| n.to_string_lossy().to_string());
    let mut cx = Ctx {
        d: &d,
        live,
        events: &mut events,
        stt: &stt,
        log: &log,
        req: 0,
        browser,
        pending: VecDeque::new(),
        utt: 0,
        memory,
        steps: Vec::new(),
        turns: 0,
        session,
        request: String::new(),
        recent: VecDeque::new(),
        last_scroll: None,
        guide: false,
        check: None,
        ahead: Vec::new(),
        last_done: None,
        typed: 0,
        changed: false,
        remote: false,
        tipped: false,
        nudged: false,
        allow_all: false,
    };
    // While you talk, the newest transcript is understood in the background (one call at a time),
    // so the answer is usually ready when you stop. Commands that two understandings in a row agree
    // on, with more coming after them, run before you finish.
    let mut talk = Talk::default();
    // An unfinished sentence ("Search for...") waits here to be joined with what you say next.
    let mut held: Option<(String, Instant)> = None;
    println!("\nlistening: just speak, or type a command (q quits)");
    loop {
        let event = match cx.pending.pop_front() {
            Some(e) => e,
            None => match cx.events.recv().await {
                Some(e) => e,
                None => break,
            },
        };
        match event {
            Event::Typed(line) => {
                let line = line.trim().to_string();
                if matches!(line.as_str(), "q" | "quit" | "exit") {
                    cx.apply_check(true).await;
                    break;
                }
                if line.is_empty() {
                    continue;
                }
                cx.req += 1;
                log.event(cx.req, "typed", json!({"text": line}));
                handle(&mut cx, &client, &spec, &line, None, Instant::now()).await;
            }
            Event::Task { text, reply } => {
                cx.req += 1;
                log.event(cx.req, "typed", json!({"text": text, "from": "another program"}));
                cx.remote = true;
                let outcome = handle(&mut cx, &client, &spec, &text, None, Instant::now()).await;
                cx.remote = false;
                let _ = reply.send(outcome);
            }
            Event::Partial { id, audio, settled } => {
                // Only the newest partial matters; skip this one if more of the utterance is waiting.
                while let Ok(e) = cx.events.try_recv() {
                    cx.pending.push_back(e);
                }
                if cx.pending.iter().any(|e| matches!(e, Event::Partial { id: i, .. } | Event::Spoken { id: i, .. } if *i == id)) {
                    continue;
                }
                let (heard, raw, dt) = cx.hear(&audio)?;
                println!("  ... {heard}   ({} of speech, transcribed in {}{})", ms(Duration::from_secs_f64(audio.len() as f64 / RATE as f64)), ms(dt), if settled { ", silence began" } else { "" });
                log.event(cx.req, "partial", json!({"utterance": id, "text": heard, "audio_s": audio.len() as f64 / RATE as f64, "stt_ms": dt.as_millis() as u64, "settled": settled}));
                if id != talk.utt {
                    talk = Talk { utt: id, ..Default::default() };
                }
                if heard.is_empty() {
                    continue;
                }
                // Understand what will be compared at the end: a held start plus this.
                let text = joined(&held, &heard);
                if settled {
                    talk.settled = Some((audio.len(), heard, raw));
                    // Likely the whole request: understand it now, replacing an older guess.
                    if talk.task.as_ref().is_some_and(|(t, _)| !same_text(t, &text)) {
                        talk.task.take().unwrap().1.abort();
                    }
                }
                // A background understanding finished: run what it is sure of.
                if talk.task.as_ref().is_some_and(|(_, h)| h.is_finished()) {
                    let (t, h) = talk.task.take().unwrap();
                    if let Ok(Ok(u)) = h.await {
                        let lines: Vec<String> = u.cmds.iter().map(|(c, _)| format!("{c:?}")).collect();
                        while !u.wait && !u.ignore && talk.ran.len() + 1 < u.cmds.len() && talk.prev.get(talk.ran.len()) == lines.get(talk.ran.len()) {
                            let (cmd, flagged) = u.cmds[talk.ran.len()].clone();
                            if flagged || matches!(cmd, Cmd::Look(_)) {
                                break;
                            }
                            talk.ran.push(lines[talk.ran.len()].clone());
                            cx.req += 1;
                            cx.utt = id;
                            println!("  -> running while you talk: {cmd:?}");
                            log.event(cx.req, "early", json!({"utterance": id, "cmd": format!("{cmd:?}"), "partial": t}));
                            if let Err(e) = cx.act(&step_line(&cmd), &cmd, false, spec.coords, (1, 1), Instant::now()).await {
                                println!("    failed: {e:#}");
                            }
                        }
                        talk.prev = lines;
                        talk.done = Some((t, u));
                    }
                }
                if talk.task.is_none() && talk.done.as_ref().is_none_or(|(t, _)| !same_text(t, &text)) {
                    let (c, t, b, l) = (client.clone(), text.clone(), cx.browser.clone(), cx.context());
                    talk.task = Some((text.clone(), tokio::spawn(crate::agent::understand::understand(c, t, b, l))));
                }
            }
            Event::Spoken { id, audio, ended } => {
                // Transcribed when the silence began and nothing said since: that text is final.
                let since = RATE * (END_SILENCE_MS - SETTLE_MS + 64) as usize / 1000;
                let reuse = talk.settled.take().filter(|(n, ..)| talk.utt == id && audio.len().saturating_sub(*n) <= since);
                let (text, raw, stt) = match reuse {
                    Some((_, text, raw)) => (text, raw, Duration::ZERO),
                    None => cx.hear(&audio)?,
                };
                cx.pending.push_front(Event::Heard { id, text, raw, audio, ended, stt });
            }
            Event::Heard { id, text: heard, raw, audio, ended, stt: dt } => {
                cx.req += 1;
                let waited = ended.elapsed().saturating_sub(dt);
                let talked = std::mem::take(&mut talk);
                cx.utt = 0;
                let wav = log.save(format!("{:03}.wav", cx.req), &wav_bytes(&audio)?);
                log.event(
                    cx.req,
                    "heard",
                    json!({"utterance": id, "text": heard, "raw": raw, "audio": wav, "audio_s": audio.len() as f64 / RATE as f64,
                           "end_of_speech_wait_ms": waited.as_millis() as u64, "stt_ms": dt.as_millis() as u64, "ran_while_talking": talked.ran.len()}),
                );
                if heard.is_empty() {
                    println!("  (ignored noise: {raw:?})");
                    continue;
                }
                let said = joined(&held, &heard);
                held = None;
                let ahead = cx.ahead.iter().position(|a| a.id == id).map(|p| cx.ahead.remove(p));
                // Worked before with position-free steps: replay it, no model call to wait for.
                let known = routines::save_request(&said).is_some() || routines::find(&said).is_some() || (cx.memory.replay(&said).is_some() && !(live && cx.memory.rephrase_of_last(&said, unix_ms())));
                if talked.ran.is_empty() && known {
                    println!("  heard: {said:?}   (end of speech +{} · speech-to-text {})", ms(waited), ms(dt));
                    handle(&mut cx, &client, &spec, &said, None, ended).await;
                    println!("\nlistening: just speak, or type a command (q quits)");
                    continue;
                }
                // The understanding of what you said: ready from while you talked (or while the last
                // request ran) if the words match.
                let t_u = Instant::now();
                let ready = match (talked.utt == id, talked.task, talked.done, ahead) {
                    (_, _, _, Some(a)) if said == heard => match (a.understood, a.task) {
                        (Some(u), _) => Some(u),
                        (None, Some(h)) => h.await.ok().and_then(Result::ok),
                        _ => None,
                    },
                    (true, Some((t, h)), _, _) if same_text(&t, &said) => h.await.ok().and_then(Result::ok),
                    (true, _, Some((t, u)), _) if same_text(&t, &said) => Some(u),
                    _ => None,
                };
                let early = ready.is_some();
                let u = match ready {
                    Some(u) => u,
                    None => match crate::agent::understand::understand(client.clone(), said.clone(), cx.browser.clone(), cx.context()).await {
                        Ok(u) => u,
                        Err(e) => {
                            println!("  could not understand it: {e:#}");
                            log.event(cx.req, "error", json!({"error": format!("{e:#}")}));
                            continue;
                        }
                    },
                };
                log.event(cx.req, "understood", json!({"text": said, "reply": u.raw, "wait_ms": t_u.elapsed().as_millis() as u64, "ready_while_talking": early}));
                if u.stop {
                    println!("  stop: {said:?}");
                    log.event(cx.req, "stopped", json!({"text": said}));
                    continue;
                }
                if u.wait {
                    println!("  ... waiting for the rest: {said:?}");
                    log.event(cx.req, "held", json!({"text": said}));
                    held = Some((said, Instant::now()));
                    continue;
                }
                // Skip what already ran while you talked.
                let mut u = u;
                let skip = u.cmds.iter().zip(&talked.ran).take_while(|((c, _), r)| format!("{c:?}") == **r).count();
                u.cmds.drain(..skip);
                if skip > 0 && u.cmds.is_empty() {
                    continue;
                }
                println!("  heard: {said:?}   (end of speech +{} · speech-to-text {} · understood +{}{})", ms(waited), ms(dt), ms(t_u.elapsed()), if early { ", while you talked" } else { "" });
                handle(&mut cx, &client, &spec, &said, Some(u), ended).await;
                println!("\nlistening: just speak, or type a command (q quits)");
            }
        }
    }
    Ok(())
}

/// Run commands in order; `look` hands over to the screenshot agent. Returns (looked, (how, summary)).
async fn run_cmds(cx: &mut Ctx<'_>, client: &Client, spec: &Spec, cmds: Vec<(Cmd, bool)>, t0: Instant) -> (bool, (&'static str, String)) {
    let n = cmds.len();
    for (i, (cmd, flagged)) in cmds.into_iter().enumerate() {
        if let Cmd::Look(goal) | Cmd::Show(goal) = &cmd {
            cx.guide = matches!(cmd, Cmd::Show(_));
            println!("  screenshot agent{}: {goal:?}", if cx.guide { " (guide: shows, never acts)" } else { "" });
            let done = cx.steps.clone();
            let r = agent(cx, client, spec, goal, done, t0).await.unwrap_or_else(|e| {
                println!("  error: {e:#}");
                cx.log.event(cx.req, "error", json!({"error": format!("{e:#}")}));
                ("error", String::new())
            });
            return (true, r);
        }
        let line = step_line(&cmd);
        match cx.act(&line, &cmd, flagged, spec.coords, (1, 1), t0).await {
            Ok(true) => cx.steps.push(stored(&cmd, flagged)),
            Ok(false) => {}
            // It doesn't fit the screen any more: the agent takes over from here.
            Err(e) if cx.live => {
                println!("    failed: {e:#}; the screen agent takes over");
                cx.log.event(cx.req, "handoff", json!({"step": line, "error": format!("{e:#}")}));
                let mut done = cx.steps.clone();
                done.push(format!("FAILED {line}: {e:#}"));
                let goal = cx.request.clone();
                let r = agent(cx, client, spec, &goal, done, t0).await.unwrap_or_else(|e| {
                    cx.log.event(cx.req, "error", json!({"error": format!("{e:#}")}));
                    ("error", String::new())
                });
                return (true, r);
            }
            Err(e) => {
                println!("    failed: {e:#}");
                return (false, ("error", String::new()));
            }
        }
        if cx.taken_over() {
            return (false, ("kill_switch", String::new()));
        }
        // Let each step land before the next; a page or app that is opening needs longer.
        if i + 1 < n && cx.live && matches!(cmd, Cmd::Tap { .. }) {
            // The next step may name something the old screen has too: wait for the new one.
            if let Some(why) = cx.settle(client, Duration::from_millis(120), Duration::from_millis(120), Duration::from_secs(2)).await {
                return (false, (why, String::new()));
            }
        } else if i + 1 < n {
            let slow = matches!(&cmd, Cmd::Open(w) if !elements::following() || matches!(open_target(w), Some(Target::Url(_)))) || matches!(cmd, Cmd::Search(_)) || matches!(&cmd, Cmd::Press(k) if k.contains("enter"));
            if cx.pause(client, Duration::from_millis(if slow { 1500 } else { 150 })).await {
                println!("  stopped: you said stop or corrected it");
                return (false, ("interrupted", String::new()));
            }
        }
    }
    (false, ("done", String::new()))
}

/// The earlier requests as the planner sees them. The same request before this one is left out: a
/// "done" next to it made the model answer "already done" when it was asked to do it again.
fn earlier_for(recent: &VecDeque<String>, said: &str) -> (String, &'static str) {
    let same = |r: &str| r.trim_start_matches('"').split_once("\": ").is_some_and(|(q, _)| same_text(q, said));
    let rest: Vec<String> = recent.iter().filter(|r| !same(r)).map(|r| format!("- {r}")).collect();
    let again = if rest.len() < recent.len() { "\nThey asked this before and want it done again now, from what is in front of them. Old results elsewhere don't count." } else { "" };
    let earlier = if rest.is_empty() { String::new() } else { format!("\nTheir earlier requests (oldest first), only for what this one leaves out:\n{}", rest.join("\n")) };
    (earlier, again)
}

/// Same words, ignoring case and punctuation.
fn same_text(a: &str, b: &str) -> bool {
    crate::agent::memory::words(a) == crate::agent::memory::words(b)
}

/// The utterance in progress: its background understanding, the last finished one, and what ran early.
#[derive(Default)]
struct Talk {
    utt: u64,
    /// The transcript taken as the silence began: (audio length, text, raw).
    settled: Option<(usize, String, String)>,
    task: Option<(String, tokio::task::JoinHandle<Result<Understood>>)>,
    done: Option<(String, Understood)>,
    prev: Vec<String>,
    ran: Vec<String>,
}

/// An unfinished sentence held from just before ("search for...") joined with what came next.
fn joined(held: &Option<(String, Instant)>, heard: &str) -> String {
    match held {
        Some((before, at)) if at.elapsed() < Duration::from_secs(8) => format!("{} {heard}", before.trim_end_matches(['.', ',', '…'])),
        _ => heard.to_string(),
    }
}

/// Run one request and log how it ended: replayed from memory, or understood (given, or asked
/// for now) into direct commands, handing over to the screenshot agent at `look`.
async fn handle(cx: &mut Ctx<'_>, client: &Client, spec: &Spec, said: &str, understood: Option<Understood>, t0: Instant) -> Value {
    STOP.store(false, Ordering::Relaxed);
    cx.changed = false;
    if let Some(name) = routines::save_request(said) {
        return save_last(cx, &name);
    }
    (cx.steps, cx.turns, cx.request) = (Vec::new(), 0, said.to_string());
    cx.live = crate::app::settings::LIVE.load(Ordering::Relaxed); // the panel can switch it
    cx.apply_check(false).await;
    if cx.d.in_corner() {
        println!("  mouse is in a corner (kill switch): move it away first");
        cx.log.event(cx.req, "end", json!({"request": said, "how": "kill_switch_already_on"}));
        return json!({"how": "kill_switch", "summary": "The mouse is in a screen corner, which stops Paraglide. Move it away first."});
    }
    cx.d.arm();
    cx.find_front().await;
    let quick = instant(said, cx.last_scroll.filter(|(_, at)| at.elapsed() < Duration::from_secs(15)).map(|(n, _)| n));
    let routine = routines::find(said);
    let by_routine = routine.as_ref().map(|(r, values)| r.steps_with(values));
    let replay = by_routine.or_else(|| quick.clone()).or_else(|| cx.memory.replay(said).filter(|_| !(cx.live && cx.memory.rephrase_of_last(said, unix_ms()))));
    let u = match (&replay, understood) {
        (Some(_), _) => Understood::default(),
        (None, Some(u)) => u,
        (None, None) => match crate::agent::understand::understand(client.clone(), said.to_string(), cx.browser.clone(), cx.context()).await {
            Ok(u) => {
                cx.log.event(cx.req, "understood", json!({"text": said, "reply": u.raw, "wait_ms": t0.elapsed().as_millis() as u64}));
                u
            }
            Err(e) => {
                println!("  could not understand it: {e:#}");
                cx.log.event(cx.req, "error", json!({"error": format!("{e:#}")}));
                cx.log.event(cx.req, "end", json!({"request": said, "route": "", "how": "error", "summary": "", "total_ms": t0.elapsed().as_millis() as u64, "steps": []}));
                return json!({"how": "error", "summary": format!("could not understand it: {e:#}")});
            }
        },
    };
    // The same request again is a request, however well the last one went.
    let u = if u.feedback.is_some() && cx.memory.rephrase_of_last(said, unix_ms()) {
        Understood { cmds: vec![(Cmd::Look(said.to_string()), false)], ..Default::default() }
    } else {
        u
    };
    // "That's wrong" / "perfect" is a verdict on the previous request, not a command.
    if let Some(r) = u.feedback {
        if let Some(req) = cx.memory.rescore_last(r, "said") {
            println!("  noted: {req:?} {}", if r > 0.0 { "worked" } else { "did not work" });
            cx.log.event(cx.req, "feedback", json!({"for": req, "reward": r}));
        }
        cx.log.event(cx.req, "ignored", json!({"text": said}));
        return json!({"how": "feedback"});
    }
    if u.ignore || u.wait || (replay.is_none() && u.cmds.is_empty()) {
        println!("  (not a request: {said:?})");
        cx.log.event(cx.req, "ignored", json!({"text": said}));
        return json!({"how": "ignored", "summary": "That wasn't a request."});
    }
    // Saying the same thing again right after it "finished" means it didn't work.
    // (Not with a routine: that is the same task with other words filled in.)
    if cx.live && routine.is_none() && cx.memory.rephrase_of_last(said, unix_ms()) {
        if let Some(req) = cx.memory.rescore_last(-1.0, "rephrased") {
            println!("  learned: the last attempt at {req:?} did not work");
            cx.log.event(cx.req, "feedback", json!({"for": req, "reward": -1.0, "why": "rephrased"}));
        }
    }
    cx.make_room().await;
    let (route, (how, summary)) = if let Some(steps) = replay {
        // An instant command, or it worked last time with position-free steps: no model at all.
        let route = if routine.is_some() { "routine" } else if quick.is_some() { "instant" } else { "learned" };
        println!("  {route} (no model) -> {}   (+{})", steps.join(" / "), ms(t0.elapsed()));
        let cmds: Vec<(Cmd, bool)> = steps.iter().filter_map(|s| parse_line(s)).collect();
        if let Some(n) = cmds.iter().rev().find_map(|(c, _)| if let Cmd::Scroll(n) = c { Some(*n) } else { None }) {
            cx.last_scroll = Some((n, Instant::now()));
        }
        let (looked, r) = run_cmds(cx, client, spec, cmds, t0).await;
        if let Some((r0, _)) = routine.as_ref().filter(|_| cx.live && r.0 == "done") {
            keep_routine(cx, r0, said, looked && !steps.iter().any(|s| s.starts_with("look")), t0.elapsed().as_millis() as u64);
        }
        (route, r)
    } else {
        println!("  understood -> {}   (+{})", u.cmds.iter().map(|(c, _)| format!("{c:?}")).collect::<Vec<_>>().join(" / "), ms(t0.elapsed()));
        let (looked, r) = run_cmds(cx, client, spec, u.cmds, t0).await;
        let guided = std::mem::take(&mut cx.guide);
        (if guided { "guide" } else if looked { "agent" } else { "direct" }, r)
    };
    println!("  total {}", ms(t0.elapsed()));
    let total_ms = t0.elapsed().as_millis() as u64;
    // What it did answers the changed request, not the first words: remember it as that.
    let whole = cx.request.clone();
    let said = if cx.changed { whole.as_str() } else { said };
    let savable = !cx.changed && cx.live && how == "done" && route == "agent" && routines::Routine::learn("", said, &cx.steps).is_ok();
    let outcome = json!({"request": said, "route": route, "how": how, "summary": summary, "total_ms": total_ms, "steps": cx.steps, "savable": savable});
    cx.log.event(cx.req, "end", outcome.clone());
    if savable {
        cx.last_done = Some((said.to_string(), cx.steps.clone()));
    }
    speak(&summary);
    // Only live runs teach anything (in dry-run nothing happened on screen).
    let came = if summary.is_empty() { cx.steps.join("; ") } else { summary.clone() };
    cx.recent.push_back(format!("\"{said}\": {how}{}", if came.is_empty() { String::new() } else { format!(" ({came})") }));
    if cx.recent.len() > 4 {
        cx.recent.pop_front();
    }
    if cx.live {
        let id = unix_ms();
        // A second look at the screen, in the background: a wrong "done" must not teach the loop.
        if how == "done" && route == "agent" && !cx.steps.iter().any(|s| s.starts_with("point")) {
            if let Ok((jpeg, _, _)) = screenshot(cx.d) {
                let (client, request, summary) = (client.clone(), said.to_string(), summary.clone());
                let h = tokio::spawn(async move { crate::agent::verify::verify_done(&client, "jev", &request, &summary, &jpeg).await });
                cx.check = Some((id, said.to_string(), h));
            }
        }
        cx.memory.record(Episode {
            id,
            request: said.to_string(),
            route: route.into(),
            how: how.into(),
            steps: cx.steps.clone(),
            turns: cx.turns,
            total_ms,
            reward: reward_for(how),
            session: cx.session.clone(),
        });
    }
    outcome
}

/// "Save this": keep the last thing the screen agent finished as a routine.
fn save_last(cx: &mut Ctx<'_>, name: &str) -> Value {
    let saved = match &cx.last_done {
        Some((request, steps)) => routines::Routine::learn(name, request, steps).and_then(|r| routines::save(r.clone()).map(|_| r)),
        None => Err(anyhow::anyhow!("nothing to save yet: do something on the screen first, then say \"save this\"")),
    };
    let (how, summary) = match saved {
        Ok(r) => ("done", format!("Saved. Say \"{}\" to run it.", r.says)),
        Err(e) => ("error", format!("Not saved: {e:#}")),
    };
    println!("  {summary}");
    cx.log.event(cx.req, "end", json!({"request": cx.request, "route": "save", "how": how, "summary": summary, "total_ms": 0, "steps": []}));
    speak(&summary);
    json!({"how": how, "summary": summary})
}

/// A routine finished: count it, and when the agent had to finish it, keep the steps that worked.
fn keep_routine(cx: &Ctx<'_>, old: &routines::Routine, said: &str, repaired: bool, total_ms: u64) {
    let better = repaired.then(|| routines::Routine::learn(&old.name, said, &cx.steps).ok()).flatten().filter(|r| memory::words(&r.says) == memory::words(&old.says));
    if let Some(r) = &better {
        println!("  the routine {:?} learned the steps that work now", old.name);
        cx.log.event(cx.req, "routine_repaired", json!({"name": old.name, "steps": r.steps}));
    }
    let r = routines::change(|all| {
        if let Some(r) = all.iter_mut().find(|r| r.name == old.name) {
            (r.runs, r.last_ms) = (r.runs + 1, total_ms);
            if let Some(b) = better {
                r.steps = b.steps;
            }
        }
        Ok(())
    });
    if let Err(e) = r {
        eprintln!("routines: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Click as ClickKind;

    #[test]
    fn parses_planner_lines() {
        assert_eq!(parse_line("click 120 45 \"Search\""), Some((Cmd::Click { x: 120.0, y: 45.0, label: "Search".into(), how: ClickKind::Left }, false)));
        assert_eq!(parse_line("- click 500 20 \"Send\" RISKY"), Some((Cmd::Click { x: 500.0, y: 20.0, label: "Send".into(), how: ClickKind::Left }, true)));
        assert_eq!(parse_line("type \"cats\""), Some((Cmd::Type("cats".into()), false)));
        assert_eq!(parse_line("press ctrl+l"), Some((Cmd::Press("ctrl+l".into()), false)));
        assert_eq!(parse_line("scroll up 3"), Some((Cmd::Scroll(-3), false)));
        assert_eq!(parse_line("done \"searched\""), Some((Cmd::Done("searched".into()), false)));
        assert_eq!(parse_line("I will now click"), None);
    }

    #[test]
    fn rest_keeps_whole_answers() {
        assert_eq!(rest("type \"hi there\""), "hi there");
        assert_eq!(rest("type hi"), "hi");
        assert_eq!(rest("done Click \"Model Recommender\" at the bottom."), "Click \"Model Recommender\" at the bottom.");
        assert_eq!(rest("done \"Log in\" to open the login page."), "\"Log in\" to open the login page.");
        assert_eq!(rest("open \"Brave\" "), "Brave");
    }

    #[test]
    fn instant_commands() {
        let i = |s: &str| instant(s, Some(6));
        assert_eq!(i("Scroll down."), Some(vec!["scroll down 5".into()]));
        assert_eq!(i("scroll up a bit"), Some(vec!["scroll up 2".into()]));
        assert_eq!(i("A little more."), Some(vec!["scroll down 3".into()]));
        assert_eq!(instant("again", None), None); // nothing to repeat
        assert_eq!(i("Next tab"), Some(vec!["press ctrl+tab".into()]));
        assert_eq!(i("press control t"), Some(vec!["press ctrl+t".into()]));
        assert_eq!(i("Type Hello World."), Some(vec!["type \"Hello World\"".into()]));
        assert_eq!(i("google rust traits"), Some(vec!["search \"rust traits\"".into()]));
        // Whole-phrase only: anything more goes to the model.
        assert_eq!(i("type a message to Sam saying I'll be late"), None);
        assert_eq!(i("scroll down to the comments"), None);
        assert_eq!(i("close all of the vs code windows"), None);
        for lines in [i("zoom in"), i("next song"), i("scroll down 3")] {
            assert!(lines.unwrap().iter().all(|l| parse_line(l).is_some()));
        }
    }

    #[test]
    fn commands_and_urls() {
        assert_eq!(parse_line("scroll down 300"), Some((Cmd::Scroll(15), false)));
        assert_eq!(parse_line("search \"latest deepseek model\""), Some((Cmd::Search("latest deepseek model".into()), false)));
        assert_eq!(parse_line("look \"play lo-fi music\" RISKY"), Some((Cmd::Look("play lo-fi music".into()), true)));
        assert_eq!(google_url("c++ news"), "https://www.google.com/search?q=c%2B%2B+news");
        // A Linux desktop file id; Windows names apps by their Start menu shortcut.
        #[cfg(target_os = "linux")]
        assert!(matches!(open_target("google-chrome"), Some(Target::App(_))) || open_target("google chrome").is_none());
        let u = crate::agent::understand::parse("open \"https://www.youtube.com\"\nlook \"play lo-fi\"");
        assert_eq!(u.cmds.len(), 2);
        assert!(crate::agent::understand::parse("wait").wait && crate::agent::understand::parse("bad").feedback == Some(-1.0));
    }

    #[test]
    fn steps_by_name() {
        let mut screen = Screen::default();
        assert!(resolve(Cmd::TapN(1), &screen).is_err());
        for line in ["tap button \"Find trips\"", "tap link \"Next\" #2", "fill field \"City\" = \"San \"Jo\" Se\"", "fill field#3 \"\" = \"x\"", "note \"A: 420\"", "see"] {
            let (cmd, _) = parse_line(line).expect(line);
            assert_eq!(step_line(&cmd), line);
        }
        assert_eq!(parse_line("tap 12 RISKY"), Some((Cmd::TapN(12), true)));
        assert_eq!(parse_line("tap [12]"), Some((Cmd::TapN(12), false)));
        assert_eq!(parse_line("fill 3 \"New York\""), Some((Cmd::FillN(3, "New York".into()), false)));
        assert_eq!(stored(&parse_line("tap button \"Send\"").unwrap().0, true), "tap button \"Send\" RISKY");
        assert!(is_risky(&Cmd::Tap { role: "button".into(), name: "Place order".into(), nth: 0 }, false));
        assert!(sends_message("Chat with Sam", &Cmd::Tap { role: "button".into(), name: "Send".into(), nth: 0 }));
        screen.window = "x".into();
        let click = Cmd::Click { x: 1.0, y: 2.0, label: "Go".into(), how: ClickKind::Left };
        assert_eq!(resolve(click.clone(), &screen), Ok(click), "nothing by that name: the position stays");
    }

    #[test]
    fn risk_check() {
        assert!(is_risky(&Cmd::Click { x: 0.0, y: 0.0, label: "Send".into(), how: ClickKind::Left }, false));
        assert!(is_risky(&Cmd::Press("shift+delete".into()), false));
        assert!(sends_message("Chat with Sam", &Cmd::Press("enter".into())));
        assert!(!sends_message("Open Text Editor and write a poem", &Cmd::Press("enter".into())));
        assert!(sends_message("text Sam from the text editor", &Cmd::Press("enter".into())));
        assert!(!sends_message("go to google.com", &Cmd::Press("enter".into())));
        assert!(is_risky(&Cmd::Scroll(1), true));
        assert!(!is_risky(&Cmd::Click { x: 0.0, y: 0.0, label: "Search".into(), how: ClickKind::Left }, false));
        assert_eq!(parse_line("double 10 20 \"report.pdf\""), Some((Cmd::Click { x: 10.0, y: 20.0, label: "report.pdf".into(), how: ClickKind::Double }, false)));
        assert_eq!(parse_line("drag 1 2 300 400"), Some((Cmd::Drag { from: (1.0, 2.0), to: (300.0, 400.0) }, false)));
        assert_eq!(parse_line("wait 300ms"), Some((Cmd::Wait(300), false)));
        assert_eq!(parse_line(&step_line(&Cmd::Click { x: 5.0, y: 6.0, label: "File".into(), how: ClickKind::Right })).map(|c| c.0), Some(Cmd::Click { x: 5.0, y: 6.0, label: "File".into(), how: ClickKind::Right }));
    }

    #[test]
    fn hidden_pages_and_same_apps() {
        let mut s = Screen { window: "Shop - Brave".into(), ..Default::default() };
        assert!(cfg!(not(target_os = "linux")) || hides_its_pages(&s));
        s.page = true; // a short page is still a page
        assert!(!hides_its_pages(&s));
        assert!(elements::same_app("gnome-text-editor", "Text Editor") && elements::same_app("Brave Browser", "brave"));
        assert!(!elements::same_app("gnome-calculator", "Text Editor") && !elements::same_app("", "Files"));
    }

    #[test]
    fn asking_again_does_it_again() {
        let recent = VecDeque::from(["\"sign up Dana\": done (Signed up)".to_string(), "\"open the shop\": done".to_string()]);
        let (earlier, again) = earlier_for(&recent, "Sign up Dana.");
        assert!(!earlier.contains("Dana") && earlier.contains("shop") && !again.is_empty());
        assert!(earlier_for(&recent, "sign up Sam").1.is_empty());
    }

    #[test]
    fn text_over_several_lines() {
        let read = |lines: &[&str]| {
            let mut open = None;
            let v: Vec<String> = lines.iter().filter_map(|l| whole_line(&mut open, l)).collect();
            (v, open)
        };
        let (v, open) = read(&["type \"The sea,", "it calls\"", "done \"Wrote it\""]);
        assert_eq!((v.len(), open), (2, None));
        assert_eq!(parse_line(&v[0]), Some((Cmd::Type("The sea,\nit calls".into()), false)));
        assert_eq!(read(&["tap 3", "done 13\" laptop found\""]).0.len(), 2);
        // Its line break presses Enter, which sends a chat message.
        assert!(sends_message("Tell Sam hello", &Cmd::Type("hi\nthere".into())));
        assert!(!sends_message("Write a poem", &Cmd::Type("hi\nthere".into())));
    }

    #[test]
    fn unsaved_work_is_never_dropped_silently() {
        for b in ["Discard", "Don't Save", "Don’t save", "Close without Saving", "Overwrite"] {
            assert!(is_risky(&Cmd::Tap { role: "button".into(), name: b.into(), nth: 0 }, false), "{b}");
        }
        assert!(!is_risky(&Cmd::Tap { role: "button".into(), name: "Save".into(), nth: 0 }, false));
    }

    #[test]
    fn pointing_is_never_replayed() {
        assert!(matches!(parse_line("point 10 20 \"The cheapest\""), Some((Cmd::Point { .. }, false))));
        assert!(by_position("point 10 20 \"The cheapest\""));
    }
}
