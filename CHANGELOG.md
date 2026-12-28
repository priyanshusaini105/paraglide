# Changelog

## Unreleased

**Android**
- New screens: one big button to talk, a box to type in, setup one step at a time, and settings of their own.
- Tap the microphone once and keep talking. While it stays on, only a tap or "yes, do it" approves a risky step.
- Drag the microphone anywhere; it stays on that side.
- Switches itself off when a payment or bank app opens, with a Quick Settings switch to turn it on again.
- MCP both ways: use the tools of other MCP servers, and let an AI app on your computer use the phone.

## v0.4.0

- **macOS preview:** screen, mouse, keys, microphone, apps, Metal speech and the Mac keychain. Checked live on
  CI's Mac, not yet by voice on a real one.
- Settings checks an API key with the provider before saving it, says what you have spent, and can remove it.
- A key saved in Settings now beats an older one in `.env`; before, `.env` won again after a restart (Linux).
- Enter in the key field saves the key instead of closing Settings.

## v0.3.0

**Finishes real tasks**
- Reads buttons, fields and links by name on Linux instead of guessing positions from a screenshot.
- Plans, takes notes, compares options, notices when it goes in circles, and looks before it says done.
- Say or type a change while it works and it changes course.
- Brings an app that is already open to the front instead of leaving it behind the current window.
- DeepSeek V4.1 Flash-1214 is the default screen agent; Claude Haiku 5.5 handles pictures and stuck turns.

**Routines**
- "Save this" keeps the last task as a routine with inputs. It replays without a model, and the agent
  takes over when a step no longer fits, then repairs the routine.

**Talks back on the screen**
- New floating bar: one line for what it hears and does, a card for questions, and written answers.
- Circles things and writes notes beside them: "show me where…", "circle the cheapest one".
- Quieter window design, dark mode, a Routines page and a Stop button.

**Works with other agents**
- `paraglide mcp`: run tasks and routines, see the screen, check status, stop.

**Safety**
- Another program can never approve a risky step. A "no" is kept for the rest of the task.
- Discarding or overwriting unsaved work asks first, like deleting.
- Clicking Allow or Skip no longer counts as you taking over the mouse.

**Fixes**
- The first click and first typed words of a session were lost.
- Typed keys went nowhere right after the window minimized.
- Speech moves to the CPU when the graphics memory is nearly full, instead of crashing.
- `paraglide doctor` says when your browser hides its pages.

**Android (new, untested on a phone)**
- A voice app that reads and presses the phone's screen, with approvals and routines.

## v0.2.0

**Faster, without a model**
- Instant commands: scrolling ("scroll down a bit", "a little more"), tabs, zoom, back and forward,
  reload, copy, paste, undo, select all, media keys, `press ctrl shift t`, `type …`, `google …` and
  `open …`. They run in about a millisecond with no model call.

**Does more**
- Double-click, right-click, drag and wait.
- Guide mode: "show me how to …" points at the right place and explains it, and never clicks.
- Spoken answers (Linux: spd-say or espeak-ng; Windows: built in), and any language Whisper knows.
- Local models (Ollama, LM Studio, any OpenAI-compatible server) and Anthropic.

**Looks and feels like an assistant**
- Paraglide's own pointer glides to what it's about to click, and shows what it's doing: looking,
  waiting for your OK, done, or stopped.
- A floating dark dock at the top of the screen, with Allow and Skip for risky steps.

**You stay in control**
- You take over: moving the mouse stops a live run. A screen corner works too, and on Windows,
  Esc twice.
- Push to talk, as an option: hold Ctrl+Space (Linux) or Right Ctrl (Windows). Always-on is still
  the default.
- Risky steps can go ahead after a countdown unless you skip them, as an option. By default they
  wait for your Allow.

**Easier to set up**
- One-line installers: `curl -fsSL https://priyanshusaini105.github.io/paraglide/install.sh | sh`
  (Linux) and `irm https://priyanshusaini105.github.io/paraglide/install.ps1 | iex` (Windows).
- Settings and first run: paste your API keys (OpenRouter, Groq, Gemini, Cerebras, OpenAI,
  Anthropic) into the window; they're kept in your system keyring, never in a file. Pick dry run
  or live, language, spoken answers.
- `paraglide doctor` checks the setup (including whether your key is over its spending limit) and
  says how to fix what's missing.

**Fixes**
- Groq's gpt-oss models work (they can't switch thinking off; Paraglide asks for "low").
- Paraglide works when started from another folder or a shortcut.

## v0.1.2

- First Windows build (preview), alongside Linux.

## v0.1.0

- First release: voice in, actions on screen, on GNOME (Wayland).
